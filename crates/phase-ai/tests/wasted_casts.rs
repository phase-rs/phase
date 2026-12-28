//! Casts and activations that do nothing, and the same cards when they do something.
//!
//! Reported from play: Deepwood Ghoul regenerated again and again with nothing
//! threatening it, Tormod's Crypt sacrificed at empty graveyards, Thoughtseize cast at
//! an empty hand, Unholy Heat for 2 at a 2/4, and Earthquake announced for 0. Every
//! board here uses real cards and prompts the engine issues.
// The auto-trait (`Send`) proof for the im-backed `GameState` exceeds the default
// recursion limit of 128 (a future-incompatibility error on newer toolchains).
#![recursion_limit = "512"]

use engine::database::card_db::CardDatabase;
use engine::game::casting::cast_spell_face_choice_available;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::{choose_action, score_candidates};
use rand::rngs::SmallRng;
use rand::SeedableRng;

const DEEPWOOD_GHOUL: &str = "Pay 2 life: Regenerate this creature.";
const RIVER_BOA: &str = "Islandwalk (This creature can't be blocked as long as defending player controls an Island.)\n{G}: Regenerate this creature.";
const GOBLIN_TURNCOAT: &str = "Sacrifice a Goblin: Regenerate this creature.";
const TYPHOID_RATS: &str =
    "Deathtouch (Any amount of damage this deals to a creature is enough to destroy it.)";
const EVERLASTING_TORMENT: &str = "Players can't gain life.\nDamage can't be prevented.\nAll damage is dealt as though its source had wither. (A source with wither deals damage to creatures in the form of -1/-1 counters.)";
const REANIMATE: &str = "Put target creature card from a graveyard onto the battlefield under your control. You lose life equal to that card's mana value.";
const ARCANE_HEIST: &str = "You may cast target instant or sorcery card from an opponent's graveyard without paying its mana cost. If that spell would be put into their graveyard, exile it instead.\nCipher (Then you may exile this spell card encoded on a creature you control. Whenever that creature deals combat damage to a player, its controller may cast a copy of the encoded card without paying its mana cost.)";
const MIRROR_ENTITY: &str = "Changeling (This card is every creature type.)\n{X}: Until end of turn, creatures you control have base power and toughness X/X and gain all creature types.";
const CHIMERIC_STAFF: &str =
    "{X}: This artifact becomes an X/X Construct artifact creature until end of turn.";
const COFFIN_PURGE: &str = "Exile target card from a graveyard.\nFlashback {B} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const BIOMASS_MUTATION: &str =
    "Creatures you control have base power and toughness X/X until end of turn.";
const LUNAR_FRENZY: &str =
    "Target creature you control gets +X/+0 and gains first strike and trample until end of turn.";
const TYVARS_STAND: &str = "Target creature you control gets +X/+X and gains hexproof and indestructible until end of turn. (It can't be the target of spells or abilities your opponents control. Damage and effects that say \"destroy\" don't destroy it.)";
const FRACTALIZE: &str = "Until end of turn, target creature becomes a green and blue Fractal with base power and toughness each equal to X plus 1. (It loses all other colors and creature types.)";
const MURDER: &str = "Destroy target creature.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const TERMINATE: &str = "Destroy target creature. It can't be regenerated.";
const PATH_TO_EXILE: &str = "Exile target creature. Its controller may search their library for a basic land card, put that card onto the battlefield tapped, then shuffle.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const THOUGHTSEIZE: &str = "Target player reveals their hand. You choose a nonland card from it. That player discards that card. You lose 2 life.";
const DURESS: &str = "Target opponent reveals their hand. You choose a noncreature, nonland card from it. That player discards that card.";
const BRAINBITE: &str = "Target opponent reveals their hand. You choose a card from it. That player discards that card.\nDraw a card.";
const LEYLINE_OF_SANCTITY: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou have hexproof. (You can't be the target of spells or abilities your opponents control.)";
const MONASTERY_SWIFTSPEAR: &str = "Haste\nProwess (Whenever you cast a noncreature spell, this creature gets +1/+1 until end of turn.)";
const TORMODS_CRYPT: &str = "{T}, Sacrifice this artifact: Exile target player's graveyard.";
const NIHIL_SPELLBOMB: &str = "{T}, Sacrifice this artifact: Exile target player's graveyard.\nWhen this artifact is put into a graveyard from the battlefield, you may pay {B}. If you do, draw a card.";
const MAYHEM_DEVIL: &str =
    "Whenever a player sacrifices a permanent, this creature deals 1 damage to any target.";
const EARTHQUAKE: &str =
    "Earthquake deals X damage to each creature without flying and each player.";
const FIREBALL: &str = "This spell costs {1} more to cast for each target beyond the first.\nFireball deals X damage divided evenly, rounded down, among any number of targets.";
const WORLDSOULS_RAGE: &str = "Worldsoul's Rage deals X damage to any target. Put up to X land cards from your hand and/or graveyard onto the battlefield tapped.";
const UNHOLY_HEAT: &str = "Unholy Heat deals 2 damage to target creature or planeswalker.\nDelirium — Unholy Heat deals 6 damage instead if there are four or more card types among cards in your graveyard.";
const CHANDRAS_OUTRAGE: &str =
    "Chandra's Outrage deals 4 damage to target creature and 2 damage to that creature's controller.";
const MONSTROUS_EMERGENCE: &str = "As an additional cost to cast this spell, choose a creature you control or reveal a creature card from your hand.\nMonstrous Emergence deals damage equal to the power of the creature you chose or the card you revealed to target creature.";
const BITUMINOUS_BLAST: &str = "Cascade (When you cast this spell, exile cards from the top of your library until you exile a nonland card that costs less. You may cast it without paying its mana cost. Put the exiled cards on the bottom in a random order.)\nBituminous Blast deals 4 damage to target creature.";
const SCATTERSHOT: &str = "Scattershot deals 1 damage to target creature.\nStorm (When you cast this spell, copy it for each spell cast before it this turn. You may choose new targets for the copies.)";
const PHOTON_BLAST_BARRAGE: &str = "When you cast this spell, copy it X times. You may choose new targets for the copies.\nPhoton Blast Barrage deals 1 damage to target creature.";
const GOBLIN_BARRAGE: &str = "Kicker—Sacrifice an artifact or Goblin. (You may sacrifice an artifact or Goblin in addition to any other costs as you cast this spell.)\nGoblin Barrage deals 4 damage to target creature. If this spell was kicked, it also deals 4 damage to target player or planeswalker.";
const MIZZIUM_MORTARS: &str = "Mizzium Mortars deals 4 damage to target creature you don't control.\nOverload {3}{R}{R}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
const NIGHTMARE_VOID: &str = "Target player reveals their hand. You choose a card from it. That player discards that card.\nDredge 2 (If you would draw a card, you may mill two cards instead. If you do, return this card from your graveyard to your hand.)";
const ARCLIGHT_PHOENIX: &str = "Flying, haste\nAt the beginning of combat on your turn, if you've cast three or more instant and sorcery spells this turn, return this card from your graveyard to the battlefield.";
const PHYREXIAN_ARENA: &str = "At the beginning of your upkeep, you draw a card and lose 1 life.";
const TEFERI: &str = "[+1]: Draw a card. At the beginning of the next end step, untap up to two lands.\n[−3]: Put target nonland permanent into its owner's library third from the top.\n[−8]: You get an emblem with \"Whenever you draw a card, exile target permanent an opponent controls.\"";

const LEVELS: [AiDifficulty; 3] = [
    AiDifficulty::Medium,
    AiDifficulty::Hard,
    AiDifficulty::VeryHard,
];
const SEEDS: u64 = 12;
const P2: PlayerId = PlayerId(2);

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

/// The AI's main phase, with stocked libraries, so no line ends by drawing from an empty one.
fn board(lands: &[ManaColor]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 30]);
    scenario.with_library_top(P1, &["Forest"; 30]);
    for &color in lands {
        scenario.add_basic_land(P0, color);
    }
    scenario
}

fn act(runner: &mut GameRunner, action: GameAction) {
    let name = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    act(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

/// The engine chooses the only legal target itself.
fn target_if_asked(runner: &mut GameRunner, target: ObjectId) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
        );
    }
}

/// Whether `action` casts or activates `source`.
fn uses(action: &GameAction, source: ObjectId) -> bool {
    match action {
        GameAction::CastSpell { object_id, .. } => *object_id == source,
        GameAction::ActivateAbility { source_id, .. } => *source_id == source,
        _ => false,
    }
}

/// The policy verdict on using `source`, which the engine must offer; `None` for a
/// rejected one. VeryEasy does not search, so its scores are the verdicts themselves.
fn verdict(state: &GameState, source: ObjectId) -> Option<f64> {
    let config = config(AiDifficulty::VeryEasy);
    assert!(!config.search.enabled, "reach guard: scores are verdicts");
    let scores = score_candidates(state, P0, &config);
    let (_, score) = scores
        .iter()
        .find(|(action, _)| uses(action, source))
        .unwrap_or_else(|| panic!("reach guard: the engine offers it, got {scores:?}"));
    score.is_finite().then_some(*score)
}

/// How many times the AI uses `source` before the current turn ends. P1 only passes and
/// answers its own prompts.
fn uses_this_turn(state: &GameState, source: ObjectId, level: AiDifficulty, seed: u64) -> usize {
    let config = config(level);
    let mut rng = SmallRng::seed_from_u64(seed);
    let mut runner = GameRunner::from_state(state.clone());
    let number = state.turn_number;
    let mut used = 0;
    for _ in 0..120 {
        let state = runner.state();
        if state.turn_number != number || matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return used;
        }
        let action = match (&state.waiting_for, state.waiting_for.acting_player()) {
            (WaitingFor::Priority { .. }, Some(player)) if player != P0 => GameAction::PassPriority,
            (_, Some(player)) => {
                choose_action(state, player, &config, &mut rng).expect("a prompt has an answer")
            }
            (other, _) => panic!("unexpected prompt {other:?}"),
        };
        used += usize::from(uses(&action, source));
        act(&mut runner, action);
    }
    panic!("{level:?} seed {seed}: the turn never ended");
}

/// At each level, the seeds out of [`SEEDS`] on which `holds`.
fn tally(row: &str, holds: impl Fn(AiDifficulty, u64) -> bool) -> [usize; 3] {
    let counts = LEVELS.map(|level| (0..SEEDS).filter(|&seed| holds(level, seed)).count());
    println!("@@ {row}: {counts:?} of {SEEDS}");
    counts
}

fn turns_that_use(row: &str, state: &GameState, source: ObjectId) -> [usize; 3] {
    tally(row, |level, seed| {
        uses_this_turn(state, source, level, seed) > 0
    })
}

fn answer(state: &GameState, level: AiDifficulty, seed: u64) -> GameAction {
    let mut rng = SmallRng::seed_from_u64(seed);
    choose_action(state, P0, &config(level), &mut rng).expect("a prompt has an answer")
}

const NEVER: [usize; 3] = [0; 3];
const ALWAYS: [usize; 3] = [SEEDS as usize; 3];

// --- Regeneration ---

#[derive(Clone, Copy, Debug, PartialEq)]
enum Regenerator {
    DeepwoodGhoul,
    RiverBoa,
}

fn add_regenerator(scenario: &mut GameScenario, which: Regenerator) -> ObjectId {
    let (name, text) = match which {
        Regenerator::DeepwoodGhoul => ("Deepwood Ghoul", DEEPWOOD_GHOUL),
        Regenerator::RiverBoa => ("River Boa", RIVER_BOA),
    };
    scenario.add_creature_from_oracle(P0, name, 2, 1, text).id()
}

/// Uses `source`'s ability by the action the engine offers.
fn activate(runner: &mut GameRunner, source: ObjectId) {
    let action = score_candidates(runner.state(), P0, &config(AiDifficulty::VeryEasy))
        .into_iter()
        .map(|(action, _)| action)
        .find(|action| uses(action, source))
        .expect("reach guard: the engine offers the ability");
    act(runner, action);
}

/// CR 701.19a: a shield with nothing to replace lasts only until end of turn.
#[test]
fn an_unthreatened_creature_is_not_regenerated() {
    for which in [Regenerator::DeepwoodGhoul, Regenerator::RiverBoa] {
        let mut scenario = board(&[ManaColor::Green; 2]);
        let source = add_regenerator(&mut scenario, which);
        let state = scenario.build().state().clone();
        let idle = turns_that_use(&format!("{which:?}, nothing happening"), &state, source);
        assert_eq!(idle, NEVER, "{which:?}");
        assert_eq!(verdict(&state, source), None, "{which:?}");
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Removal {
    Murder,
    Shock,
    Terminate,
    PathToExile,
}

/// P1 has cast `removal` on the creature in response to nothing, and P0 has priority.
fn removal_on(which: Regenerator, removal: Removal, shielded: bool) -> (GameState, ObjectId) {
    use ManaCostShard::{Black, Red, White};
    let mut scenario = board(&[ManaColor::Green; 2]);
    let source = add_regenerator(&mut scenario, which);
    for color in [
        ManaColor::Black,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::White,
    ] {
        scenario.add_basic_land(P1, color);
    }
    let (name, text, cost) = match removal {
        Removal::Murder => ("Murder", MURDER, cost(1, &[Black, Black])),
        Removal::Shock => ("Shock", SHOCK, cost(0, &[Red])),
        Removal::Terminate => ("Terminate", TERMINATE, cost(0, &[Black, Red])),
        Removal::PathToExile => ("Path to Exile", PATH_TO_EXILE, cost(0, &[White])),
    };
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, name, true, text)
        .with_mana_cost(cost)
        .id();
    let mut runner = scenario.build();
    if shielded {
        activate(&mut runner, source);
        runner.resolve_top();
    }
    act(&mut runner, GameAction::PassPriority);
    cast(&mut runner, spell);
    target_if_asked(&mut runner, source);
    act(&mut runner, GameAction::PassPriority);
    let state = runner.state();
    assert_eq!(state.stack.len(), 1, "reach guard: {name} is on the stack");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    (state.clone(), source)
}

/// CR 701.19a: the shield replaces the destruction, so one activation saves the creature,
/// and the AI does not pay for a second while the first is still on the stack.
#[test]
fn a_creature_about_to_be_destroyed_is_regenerated_once() {
    for which in [Regenerator::DeepwoodGhoul, Regenerator::RiverBoa] {
        for removal in [Removal::Murder, Removal::Shock] {
            let (state, source) = removal_on(which, removal, false);
            let row = format!("{which:?}, {removal:?} on it, exactly one activation");
            let once = tally(&row, |level, seed| {
                uses_this_turn(&state, source, level, seed) == 1
            });
            assert_eq!(once, ALWAYS, "{row}");
        }
    }
}

/// CR 701.19c, and an exiled creature is not destroyed.
#[test]
fn a_creature_regeneration_cannot_save_is_not_regenerated() {
    for removal in [Removal::Terminate, Removal::PathToExile] {
        let (state, source) = removal_on(Regenerator::DeepwoodGhoul, removal, false);
        let row = format!("DeepwoodGhoul, {removal:?} on it");
        assert_eq!(turns_that_use(&row, &state, source), NEVER, "{row}");
    }
}

#[test]
fn a_shielded_creature_is_not_regenerated_again() {
    let (state, source) = removal_on(Regenerator::DeepwoodGhoul, Removal::Murder, true);
    let row = "DeepwoodGhoul with a shield, Murder on it";
    assert_eq!(turns_that_use(row, &state, source), NEVER);
}

#[derive(Clone, Copy, Debug)]
enum Combat {
    AttackUnblocked,
    AttackBlockedBy(&'static str, i32, i32),
    /// Giant Growth on the Ghoul, so only the deathtouch is lethal.
    AttackGrownBlockedByRats,
    AttackGrownBlockedByRatsWithWither,
    BlockHillGiant,
}

/// Deepwood Ghoul in combat, with P0's priority after blocks.
fn ghoul_in(combat: Combat) -> (GameState, ObjectId) {
    let mut scenario = board(&[ManaColor::Green]);
    let ghoul = add_regenerator(&mut scenario, Regenerator::DeepwoodGhoul);
    let other = match combat {
        Combat::AttackUnblocked => None,
        Combat::AttackBlockedBy(name, power, toughness) => {
            Some(scenario.add_creature(P1, name, power, toughness).id())
        }
        Combat::AttackGrownBlockedByRats | Combat::AttackGrownBlockedByRatsWithWither => Some(
            scenario
                .add_creature(P1, "Typhoid Rats", 1, 1)
                .from_oracle_text_with_keywords(&["Deathtouch"], TYPHOID_RATS)
                .id(),
        ),
        Combat::BlockHillGiant => Some(scenario.add_creature(P1, "Hill Giant", 3, 3).id()),
    };
    if matches!(combat, Combat::AttackGrownBlockedByRatsWithWither) {
        scenario.add_enchantment_from_oracle(P1, "Everlasting Torment", EVERLASTING_TORMENT);
    }
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .with_mana_cost(cost(0, &[ManaCostShard::Green]))
        .id();
    let mut runner = scenario.build();
    let (attacker, defender) = if matches!(combat, Combat::BlockHillGiant) {
        while runner.state().active_player != P1 || runner.state().phase != Phase::PreCombatMain {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { .. }
            ) {
                runner.declare_attackers(&[]).expect("no attack");
            } else {
                act(&mut runner, GameAction::PassPriority);
            }
        }
        (other.expect("a Hill Giant"), P0)
    } else {
        (ghoul, P1)
    };
    if matches!(
        combat,
        Combat::AttackGrownBlockedByRats | Combat::AttackGrownBlockedByRatsWithWither
    ) {
        cast(&mut runner, growth);
        target_if_asked(&mut runner, ghoul);
        runner.resolve_top();
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .expect("a legal attack");
    for _ in 0..4 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().phase == Phase::DeclareAttackers => {
                act(&mut runner, GameAction::PassPriority)
            }
            WaitingFor::DeclareBlockers { .. } => {
                let blocks: Vec<_> = match combat {
                    Combat::BlockHillGiant => vec![(ghoul, attacker)],
                    _ => other
                        .map(|blocker| (blocker, attacker))
                        .into_iter()
                        .collect(),
                };
                runner.declare_blockers(&blocks).expect("legal blocks");
            }
            _ => break,
        }
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ) {
        act(&mut runner, GameAction::PassPriority);
    }
    let state = runner.state();
    assert_eq!(state.phase, Phase::DeclareBlockers, "reach guard");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    (state.clone(), ghoul)
}

/// CR 704.5g + CR 704.5h: combat damage that will destroy the creature is a threat, so the
/// activation stays open. Whether 2 life is worth a 2/1 is left to the search, and only
/// VeryHard usually pays it; every level pays to keep a 5/4.
#[test]
fn a_creature_dying_in_combat_may_be_regenerated() {
    for (combat, enough) in [
        (Combat::AttackBlockedBy("Grizzly Bears", 2, 2), [0, 0, 9]),
        (Combat::AttackGrownBlockedByRats, ALWAYS),
        (Combat::BlockHillGiant, NEVER),
    ] {
        let (state, ghoul) = ghoul_in(combat);
        assert!(verdict(&state, ghoul).is_some(), "{combat:?}");
        let row = format!("DeepwoodGhoul, {combat:?}");
        let regenerated = tally(&row, |level, seed| {
            uses(&answer(&state, level, seed), ghoul)
        });
        assert!(
            regenerated.iter().zip(enough).all(|(&n, least)| n >= least),
            "{row}: {regenerated:?}"
        );
    }
}

#[test]
fn wither_does_not_hide_combat_deathtouch_from_regeneration() {
    let (state, ghoul) = ghoul_in(Combat::AttackGrownBlockedByRatsWithWither);
    assert!(verdict(&state, ghoul).is_some());
}

#[test]
fn a_creature_surviving_combat_is_not_regenerated() {
    for combat in [
        Combat::AttackUnblocked,
        Combat::AttackBlockedBy("Wall of Stone", 0, 8),
    ] {
        let (state, ghoul) = ghoul_in(combat);
        let row = format!("DeepwoodGhoul, {combat:?}");
        assert_eq!(turns_that_use(&row, &state, ghoul), NEVER, "{row}");
        assert_eq!(verdict(&state, ghoul), None, "{row}");
    }
}

/// A sacrifice paid for a shield nothing needs was already refused for its cost.
#[test]
fn regeneration_paid_with_a_sacrifice_keeps_its_verdict() {
    for with_payoff in [false, true] {
        let mut scenario = board(&[]);
        let turncoat = scenario
            .add_creature_from_oracle(P0, "Goblin Turncoat", 2, 1, GOBLIN_TURNCOAT)
            .with_subtypes(vec!["Goblin", "Mercenary"])
            .id();
        scenario
            .add_creature(P0, "Goblin Piker", 2, 1)
            .with_subtypes(vec!["Goblin", "Warrior"]);
        if with_payoff {
            scenario.add_creature_from_oracle(P0, "Mayhem Devil", 3, 3, MAYHEM_DEVIL);
        }
        assert_eq!(verdict(scenario.build().state(), turncoat), None);
    }
}

// --- Hand attack ---

fn hand_attack(scenario: &mut GameScenario, name: &str, text: &str, cost: ManaCost) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(cost)
        .id()
}

fn black() -> ManaCost {
    cost(0, &[ManaCostShard::Black])
}

#[test]
fn a_hand_attack_is_not_cast_at_empty_hands() {
    for (name, text) in [("Thoughtseize", THOUGHTSEIZE), ("Duress", DURESS)] {
        let mut scenario = board(&[ManaColor::Black]);
        let spell = hand_attack(&mut scenario, name, text, black());
        let state = scenario.build().state().clone();
        let row = format!("{name}, empty hand");
        assert_eq!(turns_that_use(&row, &state, spell), NEVER, "{row}");
        assert_eq!(verdict(&state, spell), None, "{row}");
    }
}

#[test]
fn a_hand_attack_is_cast_at_a_hand_with_cards() {
    let mut scenario = board(&[ManaColor::Black]);
    let spell = hand_attack(&mut scenario, "Thoughtseize", THOUGHTSEIZE, black());
    scenario.add_creature_to_hand(P1, "Hill Giant", 3, 3);
    scenario.add_creature_to_hand(P1, "Grizzly Bears", 2, 2);
    let state = scenario.build().state().clone();
    let cast = turns_that_use("Thoughtseize, two cards in hand", &state, spell);
    assert!(cast.iter().all(|&n| n >= 9), "{cast:?}");
}

/// Brainbite draws a card, Monastery Swiftspear grows and Nightmare Void can be dredged
/// back, whatever the hand holds.
#[test]
fn a_hand_attack_that_buys_something_else_is_not_rejected() {
    let mut scenario = board(&[
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Black,
        ManaColor::Black,
    ]);
    let brainbite = hand_attack(
        &mut scenario,
        "Brainbite",
        BRAINBITE,
        cost(2, &[ManaCostShard::Blue, ManaCostShard::Black]),
    );
    assert!(verdict(scenario.build().state(), brainbite).is_some());

    let mut scenario = board(&[ManaColor::Black]);
    let seize = hand_attack(&mut scenario, "Thoughtseize", THOUGHTSEIZE, black());
    scenario.add_creature_from_oracle(P0, "Monastery Swiftspear", 1, 2, MONASTERY_SWIFTSPEAR);
    assert!(verdict(scenario.build().state(), seize).is_some());

    let mut scenario = board(&[ManaColor::Black; 4]);
    let void = scenario
        .add_spell_to_hand(P0, "Nightmare Void", false)
        .from_oracle_text_with_keywords(&["Dredge"], NIGHTMARE_VOID)
        .with_mana_cost(cost(3, &[ManaCostShard::Black]))
        .id();
    assert!(verdict(scenario.build().state(), void).is_some());
}

/// Thoughtseize at its target prompt, with the given opposing hands. The player with the
/// empty hand has the scarier board.
fn thoughtseize_at_three_players(hands: [usize; 2], hexproof: Option<PlayerId>) -> GameState {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 30]);
    }
    scenario.add_basic_land(P0, ManaColor::Black);
    let spell = hand_attack(&mut scenario, "Thoughtseize", THOUGHTSEIZE, black());
    for (player, cards) in [P1, P2].into_iter().zip(hands) {
        for _ in 0..cards {
            scenario.add_creature_to_hand(player, "Grizzly Bears", 2, 2);
        }
        if cards == 0 {
            for _ in 0..3 {
                scenario.add_creature(player, "Vizzerdrix", 6, 6);
            }
        }
    }
    if let Some(player) = hexproof {
        scenario.add_enchantment_from_oracle(player, "Leyline of Sanctity", LEYLINE_OF_SANCTITY);
    }
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard"
    );
    runner.state().clone()
}

fn at_player(player: PlayerId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Player(player)),
    }
}

#[test]
fn a_hand_attack_aims_at_the_hand_with_cards() {
    for (hands, filled) in [([0, 3], P2), ([3, 0], P1)] {
        let state = thoughtseize_at_three_players(hands, None);
        let row = format!("Thoughtseize, hands of {hands:?}, aimed at the filled one");
        let aimed = tally(&row, |level, seed| {
            answer(&state, level, seed) == at_player(filled)
        });
        assert_eq!(aimed, ALWAYS, "{row}");
    }
}

/// With the filled hand out of reach the prompt still has an answer.
#[test]
fn a_hand_attack_still_answers_when_only_an_empty_hand_is_legal() {
    let state = thoughtseize_at_three_players([0, 3], Some(P2));
    let answered = tally(
        "Thoughtseize, the filled hand has hexproof",
        |level, seed| answer(&state, level, seed) == at_player(P1),
    );
    assert_eq!(answered, ALWAYS);
}

// --- Graveyard exile ---

fn graveyard_exile(name: &str, text: &str, graveyards: [usize; 2]) -> (GameScenario, ObjectId) {
    let mut scenario = board(&[ManaColor::Black]);
    let source = scenario.add_artifact_from_oracle(P0, name, text).id();
    for (player, cards) in [P0, P1].into_iter().zip(graveyards) {
        for _ in 0..cards {
            scenario.add_creature_to_graveyard(player, "Hill Giant", 3, 3);
        }
    }
    (scenario, source)
}

#[test]
fn a_graveyard_is_not_exiled_when_the_opponents_have_none() {
    for graveyards in [[0, 0], [2, 0]] {
        let (scenario, crypt) = graveyard_exile("Tormod's Crypt", TORMODS_CRYPT, graveyards);
        let state = scenario.build().state().clone();
        let row = format!("Tormod's Crypt, graveyards of {graveyards:?}");
        assert_eq!(turns_that_use(&row, &state, crypt), NEVER, "{row}");
        assert_eq!(verdict(&state, crypt), None, "{row}");
    }
}

#[test]
fn a_filled_graveyard_is_exiled() {
    let (scenario, crypt) = graveyard_exile("Tormod's Crypt", TORMODS_CRYPT, [0, 3]);
    let state = scenario.build().state().clone();
    let row = "Tormod's Crypt, graveyards of [0, 3]";
    assert_eq!(turns_that_use(row, &state, crypt), ALWAYS);
}

fn pass_to_p1s_main_phase(runner: &mut GameRunner) {
    for _ in 0..32 {
        if runner.state().active_player == P1 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            runner.declare_attackers(&[]).expect("no attack");
        } else {
            act(runner, GameAction::PassPriority);
        }
    }
    assert_eq!(runner.state().active_player, P1, "reach guard");
    assert_eq!(runner.state().phase, Phase::PreCombatMain, "reach guard");
}

/// P0's turn passes, then P1 casts the card at the one card in P0's graveyard, and
/// P0 has priority.
fn after_p1_targets_our_graveyard(
    (mut scenario, crypt): (GameScenario, ObjectId),
    (name, instant, text): (&str, bool, &str),
    spell_cost: ManaCost,
    lands: &[ManaColor],
) -> (GameRunner, ObjectId, ObjectId) {
    for &color in lands {
        scenario.add_basic_land(P1, color);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, name, instant, text)
        .with_mana_cost(spell_cost)
        .id();
    let mut runner = scenario.build();
    pass_to_p1s_main_phase(&mut runner);
    let target = runner.state().graveyard_of(P0)[0];
    cast(&mut runner, spell);
    target_if_asked(&mut runner, target);
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(runner.state().stack.len(), 1, "reach guard");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    (runner, crypt, target)
}

/// CR 608.2b: the AI exiles its own graveyard, whatever the opponent's holds, and Reanimate
/// has no legal target left.
#[test]
fn graveyard_exile_answers_a_reanimate_aimed_at_our_graveyard() {
    for theirs in [0, 1] {
        let (mut scenario, crypt) = graveyard_exile("Tormod's Crypt", TORMODS_CRYPT, [1, theirs]);
        scenario.add_creature(P1, "Gurmag Angler", 5, 5);
        let (runner, crypt, target) = after_p1_targets_our_graveyard(
            (scenario, crypt),
            ("Reanimate", false, REANIMATE),
            black(),
            &[ManaColor::Black],
        );
        assert!(verdict(runner.state(), crypt).is_some());
        let mut runner = runner;
        act(
            &mut runner,
            GameAction::ActivateAbility {
                source_id: crypt,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        let scores = score_candidates(runner.state(), P0, &config(AiDifficulty::VeryEasy));
        let score = |player| {
            let target = Some(TargetRef::Player(player));
            scores
                .iter()
                .find(|(action, _)| {
                    *action
                        == GameAction::ChooseTarget {
                            target: target.clone(),
                        }
                })
                .expect("reach guard: the engine offers both players")
                .1
        };
        assert!(score(P0) > score(P1), "{theirs} opposing: {scores:?}");
        let answered = tally(&format!("Crypt, {theirs} opposing"), |level, seed| {
            let mut runner = GameRunner::from_state(runner.state().clone());
            let choice = answer(runner.state(), level, seed);
            act(&mut runner, choice);
            runner.resolve_top();
            runner.state().objects[&target].zone == Zone::Exile
        });
        assert_eq!(answered, ALWAYS);
    }
}

/// Arcane Heist exiles only the spell it cast, so the card is still worth keeping from it.
#[test]
fn graveyard_exile_answers_a_theft_that_ends_in_exile() {
    let (mut scenario, crypt) = graveyard_exile("Tormod's Crypt", TORMODS_CRYPT, [0, 0]);
    scenario
        .add_spell_to_graveyard(P0, "Shock", true)
        .from_oracle_text(SHOCK);
    let (runner, crypt, _) = after_p1_targets_our_graveyard(
        (scenario, crypt),
        ("Arcane Heist", false, ARCANE_HEIST),
        cost(2, &[ManaCostShard::Blue, ManaCostShard::Blue]),
        &[ManaColor::Blue; 4],
    );
    assert!(verdict(runner.state(), crypt).is_some());
}

/// A spell that leaves the AI's graveyard alone, or only exiles from it, is no reason to
/// spend the Crypt.
#[test]
fn graveyard_exile_does_not_answer_other_spells() {
    for spell in [
        ("Coffin Purge", true, COFFIN_PURGE),
        ("Dark Ritual", true, "Add {B}{B}{B}."),
    ] {
        let (runner, crypt, _) = after_p1_targets_our_graveyard(
            graveyard_exile("Tormod's Crypt", TORMODS_CRYPT, [1, 0]),
            spell,
            black(),
            &[ManaColor::Black],
        );
        assert_eq!(verdict(runner.state(), crypt), None, "{}", spell.0);
    }
}

/// Nihil Spellbomb draws a card and Mayhem Devil deals damage, whatever is exiled.
#[test]
fn a_sacrifice_that_triggers_something_is_not_rejected() {
    let (scenario, spellbomb) = graveyard_exile("Nihil Spellbomb", NIHIL_SPELLBOMB, [0, 0]);
    assert!(verdict(scenario.build().state(), spellbomb).is_some());
    let (mut scenario, crypt) = graveyard_exile("Tormod's Crypt", TORMODS_CRYPT, [0, 0]);
    scenario.add_creature_from_oracle(P0, "Mayhem Devil", 3, 3, MAYHEM_DEVIL);
    assert!(verdict(scenario.build().state(), crypt).is_some());
}

// --- X = 0 ---

#[derive(Clone, Copy, Debug)]
enum XBurn {
    Earthquake,
    Fireball,
    WorldsoulsRage,
}

/// `burn` announced with three lands, at the X prompt.
fn x_prompt(burn: XBurn, life: i32, with_ox: bool) -> GameState {
    use ManaCostShard::{Green, Red, X};
    let (name, text, spell_cost, third) = match burn {
        XBurn::Earthquake => ("Earthquake", EARTHQUAKE, cost(0, &[X, Red]), ManaColor::Red),
        XBurn::Fireball => ("Fireball", FIREBALL, cost(0, &[X, Red]), ManaColor::Red),
        XBurn::WorldsoulsRage => (
            "Worldsoul's Rage",
            WORLDSOULS_RAGE,
            cost(0, &[X, Red, Green]),
            ManaColor::Green,
        ),
    };
    let mut scenario = board(&[ManaColor::Red, ManaColor::Red, third]);
    scenario.with_life(P0, life);
    if with_ox {
        scenario.add_creature(P1, "Pillarfield Ox", 2, 4);
    }
    let spell = hand_attack(&mut scenario, name, text, spell_cost);
    let mut runner = scenario.build();
    cast(&mut runner, spell);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { min: 0, .. }
        ),
        "reach guard"
    );
    runner.state().clone()
}

/// CR 107.3a: X=0 spends the card for nothing. The penalty is finite, because a larger X
/// can be worse (Earthquake over the AI's own creatures), so Medium still samples it at times.
#[test]
fn x_burn_is_rarely_announced_for_zero() {
    for burn in [XBurn::Earthquake, XBurn::Fireball, XBurn::WorldsoulsRage] {
        for with_ox in [true, false] {
            let state = x_prompt(burn, 20, with_ox);
            let scores = score_candidates(&state, P0, &config(AiDifficulty::VeryEasy));
            let score = |x: u32| {
                scores
                    .iter()
                    .find(|(action, _)| *action == GameAction::ChooseX { value: x })
                    .expect("reach guard: the engine offers this X")
                    .1
            };
            assert!(score(0) < score(1) - 8.0, "{burn:?}: {scores:?}");
            let row = format!("{burn:?}, ox {with_ox}, X=0");
            let [medium, hard, very_hard] = tally(&row, |level, seed| {
                answer(&state, level, seed) == GameAction::ChooseX { value: 0 }
            });
            assert!(medium <= 3 && hard == 0 && very_hard == 0, "{row}");
        }
    }
}

/// An X spell in the AI's hand, `lands` to pay for it, and one creature a side.
fn x_spell(
    (name, text, spell_cost): (&str, &str, ManaCost),
    lands: &[ManaColor],
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = board(lands);
    scenario.add_creature(P0, "Hill Giant", 3, 3);
    let ox = scenario.add_creature(P1, "Pillarfield Ox", 2, 4).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(spell_cost)
        .id();
    (scenario.build(), spell, ox)
}

/// Announcing X=0 is marked down only for a grant that is then worth nothing.
#[test]
fn a_grant_worth_nothing_at_zero_is_not_announced_for_zero() {
    use ManaCostShard::{Blue, Green, GreenBlue, X};
    let forests = [ManaColor::Green; 3];
    for (card, lands, worthless) in [
        (
            (
                "Biomass Mutation",
                BIOMASS_MUTATION,
                cost(0, &[X, GreenBlue, GreenBlue]),
            ),
            forests,
            true,
        ),
        (
            (
                "Lunar Frenzy",
                LUNAR_FRENZY,
                cost(0, &[X, ManaCostShard::Red]),
            ),
            [ManaColor::Red; 3],
            true,
        ),
        (
            ("Tyvar's Stand", TYVARS_STAND, cost(0, &[X, Green])),
            forests,
            false,
        ),
        (
            ("Fractalize", FRACTALIZE, cost(0, &[X, Blue])),
            [ManaColor::Blue; 3],
            false,
        ),
    ] {
        let name = card.0;
        let (mut runner, spell, ox) = x_spell(card, &lands);
        cast(&mut runner, spell);
        target_if_asked(&mut runner, ox);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseXValue { max: 1.., .. }
            ),
            "reach guard: {name} got {:?}",
            runner.state().waiting_for
        );
        let scores = score_candidates(runner.state(), P0, &config(AiDifficulty::VeryEasy));
        let score = |value| {
            scores
                .iter()
                .find(|(action, _)| *action == GameAction::ChooseX { value })
                .expect("the engine offers this X")
                .1
        };
        assert_eq!(score(0) < score(1) - 8.0, worthless, "{name}: {scores:?}");
    }
}

/// The same reading decides the cast when the lands leave only X=0.
#[test]
fn a_grant_that_works_at_zero_may_be_cast_for_zero() {
    use ManaCostShard::{Blue, GreenBlue, X};
    for (card, lands, allowed) in [
        (
            (
                "Biomass Mutation",
                BIOMASS_MUTATION,
                cost(0, &[X, GreenBlue, GreenBlue]),
            ),
            &[ManaColor::Green; 2][..],
            false,
        ),
        (
            ("Fractalize", FRACTALIZE, cost(0, &[X, Blue])),
            &[ManaColor::Blue][..],
            true,
        ),
    ] {
        let name = card.0;
        let (runner, spell, _) = x_spell(card, lands);
        assert_eq!(verdict(runner.state(), spell).is_some(), allowed, "{name}");
    }
}

/// CR 704.5f: a creature that becomes 0/0 dies. Chimeric Staff for 0 does that to itself,
/// and Mirror Entity to the AI's whole board.
#[test]
fn an_ability_that_makes_the_ais_creatures_0_0_is_not_activated() {
    let mut scenario = board(&[]);
    let staff = scenario
        .add_artifact_from_oracle(P0, "Chimeric Staff", CHIMERIC_STAFF)
        .id();
    let entity = scenario
        .add_creature_from_oracle(P0, "Mirror Entity", 1, 1, MIRROR_ENTITY)
        .id();
    let runner = scenario.build();
    for source in [staff, entity] {
        assert_eq!(verdict(runner.state(), source), None);
    }
}

/// With one Forest, Tyvar's Stand for 0 still saves the creature that Murder targets.
#[test]
fn a_grant_of_hexproof_may_be_cast_for_zero_in_response_to_removal() {
    let mut scenario = board(&[ManaColor::Green]);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let stand = scenario
        .add_spell_to_hand_from_oracle(P0, "Tyvar's Stand", true, TYVARS_STAND)
        .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Green]))
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .with_mana_cost(cost(1, &[ManaCostShard::Black, ManaCostShard::Black]))
        .id();
    let mut runner = scenario.build();
    pass_to_p1s_main_phase(&mut runner);
    cast(&mut runner, murder);
    target_if_asked(&mut runner, giant);
    act(&mut runner, GameAction::PassPriority);
    assert_eq!(runner.state().stack.len(), 1, "reach guard");
    assert!(verdict(runner.state(), stand).is_some());
}

/// CR 704.5a: Earthquake deals X to the AI as well, so at 1 life every larger X loses.
#[test]
fn earthquake_at_one_life_does_not_kill_the_ai() {
    let state = x_prompt(XBurn::Earthquake, 1, true);
    let zero = tally("Earthquake at 1 life, X=0", |level, seed| {
        answer(&state, level, seed) == GameAction::ChooseX { value: 0 }
    });
    assert_eq!(zero, ALWAYS);
}

// --- Burn that kills nothing ---

struct Heat {
    scenario: GameScenario,
    spell: ObjectId,
}

/// Unholy Heat and one Mountain, against the given creatures.
fn unholy_heat(creatures: &[(&str, i32, i32)]) -> Heat {
    let mut scenario = board(&[ManaColor::Red]);
    for &(name, power, toughness) in creatures {
        scenario.add_creature(P1, name, power, toughness);
    }
    let spell = add_unholy_heat(&mut scenario);
    Heat { scenario, spell }
}

fn add_unholy_heat(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Unholy Heat", true, UNHOLY_HEAT)
        .with_mana_cost(cost(0, &[ManaCostShard::Red]))
        .id()
}

const OX: (&str, i32, i32) = ("Pillarfield Ox", 2, 4);
const BEARS: (&str, i32, i32) = ("Grizzly Bears", 2, 2);

#[test]
fn burn_that_kills_nothing_is_not_cast() {
    let Heat { scenario, spell } = unholy_heat(&[OX]);
    let state = scenario.build().state().clone();
    assert_eq!(turns_that_use("Unholy Heat, a 2/4", &state, spell), NEVER);
    assert_eq!(verdict(&state, spell), None);
}

#[test]
fn nonlethal_wither_damage_can_still_weaken_a_creature() {
    let Heat {
        mut scenario,
        spell,
    } = unholy_heat(&[OX]);
    scenario.add_enchantment_from_oracle(P1, "Everlasting Torment", EVERLASTING_TORMENT);
    assert!(verdict(scenario.build().state(), spell).is_some());
}

#[test]
fn burn_that_kills_is_cast() {
    let boards = [
        ("Unholy Heat, a 2/2", unholy_heat(&[BEARS])),
        ("Unholy Heat, a 2/4 and a 2/2", unholy_heat(&[OX, BEARS])),
        ("Unholy Heat, a 2/4 and a planeswalker", {
            let mut heat = unholy_heat(&[OX]);
            heat.scenario.add_planeswalker_from_oracle(
                P1,
                "Teferi, Hero of Dominaria",
                "Teferi",
                4,
                TEFERI,
            );
            heat
        }),
    ];
    for (row, Heat { scenario, spell }) in boards {
        let state = scenario.build().state().clone();
        assert_eq!(turns_that_use(row, &state, spell), ALWAYS, "{row}");
    }
}

/// CR 608.2c: with four card types in the graveyard Unholy Heat deals 6 instead of 2.
#[test]
fn burn_with_a_condition_is_read_for_what_it_deals_now() {
    for (types, expected) in [(4, ALWAYS), (3, NEVER)] {
        let Heat {
            mut scenario,
            spell,
        } = unholy_heat(&[OX]);
        scenario.add_creature_to_graveyard(P0, "Hill Giant", 3, 3);
        scenario.add_land_to_graveyard(P0, "Mountain");
        scenario.add_spell_to_graveyard(P0, "Shock", true);
        if types == 4 {
            scenario.add_spell_to_graveyard(P0, "Day of Judgment", false);
        }
        let state = scenario.build().state().clone();
        let row = format!("Unholy Heat, a 2/4, {types} card types");
        assert_eq!(turns_that_use(&row, &state, spell), expected, "{row}");
    }
}

/// Damage that combat, another burn spell or a trigger adds to is not judged alone.
#[test]
fn burn_that_something_adds_to_is_not_rejected() {
    let Heat {
        mut scenario,
        spell,
    } = unholy_heat(&[OX]);
    scenario.add_creature_from_oracle(P0, "Monastery Swiftspear", 1, 2, MONASTERY_SWIFTSPEAR);
    assert!(
        verdict(scenario.build().state(), spell).is_some(),
        "prowess"
    );

    let Heat {
        mut scenario,
        spell,
    } = unholy_heat(&[OX]);
    scenario.add_basic_land(P0, ManaColor::Red);
    add_unholy_heat(&mut scenario);
    assert!(
        verdict(scenario.build().state(), spell).is_some(),
        "two burn spells"
    );

    let mut scenario = board(&[ManaColor::Red]);
    let ox = scenario.add_creature(P1, "Pillarfield Ox", 2, 4).id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spell = add_unholy_heat(&mut scenario);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("a legal attack");
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        act(&mut runner, GameAction::PassPriority);
    }
    runner
        .declare_blockers(&[(ox, bears)])
        .expect("a legal block");
    assert!(verdict(runner.state(), spell).is_some(), "combat damage");
}

/// Against a 5/5 none of these spells kills with the damage read off the card in hand, but
/// each may still do more: its cost sets the damage, the cast makes copies or a second
/// spell, or it can be kicked or overloaded.
#[test]
fn burn_whose_cast_may_do_more_is_not_rejected() {
    use ManaCostShard::{Black, Green, Red};
    let mut rejected = Vec::new();
    let castable = [ManaColor::Red, ManaColor::Black, ManaColor::Green];
    for (name, text, keywords, spell_cost) in [
        (
            "Monstrous Emergence",
            MONSTROUS_EMERGENCE,
            &[][..],
            cost(1, &[Green]),
        ),
        (
            "Bituminous Blast",
            BITUMINOUS_BLAST,
            &["Cascade"][..],
            cost(3, &[Black, Red]),
        ),
        ("Scattershot", SCATTERSHOT, &["Storm"], cost(2, &[Red])),
        (
            "Photon Blast Barrage",
            PHOTON_BLAST_BARRAGE,
            &[],
            cost(0, &[Red]),
        ),
        (
            "Goblin Barrage",
            GOBLIN_BARRAGE,
            &["Kicker"],
            cost(3, &[Red]),
        ),
        (
            "Mizzium Mortars",
            MIZZIUM_MORTARS,
            &["Overload"],
            cost(1, &[Red]),
        ),
    ] {
        let mut scenario = board(&[castable, castable].concat());
        scenario.add_creature(P1, "Gurmag Angler", 5, 5);
        scenario.add_creature(P0, "Gurmag Angler", 5, 5);
        let spell = scenario
            .add_spell_to_hand(P0, name, false)
            .from_oracle_text_with_keywords(keywords, text)
            .with_mana_cost(spell_cost)
            .id();
        if verdict(scenario.build().state(), spell).is_none() {
            rejected.push(name);
        }
    }
    assert_eq!(rejected, Vec::<&str>::new());
}

/// Dead kills nothing here, and Gone, the other half, returns the 5/5 to its owner's hand.
#[test]
fn a_split_card_is_not_rejected_for_one_half() {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = board(&[ManaColor::Red; 3]);
    scenario.add_creature(P1, "Gurmag Angler", 5, 5);
    let spell = scenario.add_real_card(P0, "Dead", Zone::Hand, &db);
    let state = scenario.build().state().clone();
    assert!(
        cast_spell_face_choice_available(&state.objects[&spell]),
        "reach guard: both halves are there"
    );
    assert!(verdict(&state, spell).is_some());
}

/// With two spells cast this turn a third returns Arclight Phoenix, whatever it does. An
/// upkeep trigger that doesn't look at the spells cast excuses nothing.
#[test]
fn a_wasted_cast_that_feeds_a_spell_count_is_not_rejected() {
    for (phoenix, allowed) in [(true, true), (false, false)] {
        let mut scenario = board(&[ManaColor::Red, ManaColor::Red, ManaColor::Red]);
        scenario.add_creature(P1, OX.0, OX.1, OX.2);
        if phoenix {
            scenario
                .add_creature_to_graveyard(P0, "Arclight Phoenix", 3, 2)
                .from_oracle_text(ARCLIGHT_PHOENIX);
        } else {
            scenario.add_enchantment_from_oracle(P0, "Phyrexian Arena", PHYREXIAN_ARENA);
        }
        let shocks = [(); 2].map(|()| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK)
                .with_mana_cost(cost(0, &[ManaCostShard::Red]))
                .id()
        });
        let heat = add_unholy_heat(&mut scenario);
        let seize = hand_attack(&mut scenario, "Thoughtseize", THOUGHTSEIZE, cost(0, &[]));
        let mut runner = scenario.build();
        for shock in shocks {
            runner.cast(shock).target_player(P1).resolve();
        }
        let verdicts = [heat, seize].map(|spell| verdict(runner.state(), spell).is_some());
        assert_eq!(verdicts, [allowed; 2], "phoenix {phoenix}");
    }
}

/// Chandra's Outrage also hits the creature's controller, here for the win.
#[test]
fn burn_that_also_hits_the_player_for_the_win_is_cast() {
    let mut scenario = board(&[ManaColor::Red; 4]);
    scenario.with_life(P1, 2);
    scenario.add_creature(P1, "Gurmag Angler", 5, 5);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Chandra's Outrage", true, CHANDRAS_OUTRAGE)
        .with_mana_cost(cost(2, &[ManaCostShard::Red, ManaCostShard::Red]))
        .id();
    let state = scenario.build().state().clone();
    assert!(verdict(&state, spell).is_some());
    let row = "Chandra's Outrage, a 5/5, opponent at 2 life";
    let cast = turns_that_use(row, &state, spell);
    assert!(cast.iter().all(|&n| n > 0), "{cast:?}");
}
