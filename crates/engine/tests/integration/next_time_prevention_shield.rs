//! CR 615.8: "The next time a source of your choice would deal damage ..., prevent that
//! damage" covers one damage event from that source, for every recipient it protects, and is
//! then used up. Damage from the source after that is dealt normally.
//!
//! CR 609.7: "prevent all damage a source of your choice would deal this turn" and "... by
//! sources of the color of your choice" are not used up, but stop only the sources they name.
//!
//! P0 is protected, P1 controls the source and P2 only takes damage. Oracle texts are verbatim
//! from MTGJSON.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::derived_views::{derive_filtered_views, derive_views};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::game::{rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization};
use engine::types::ability::{
    ChoiceType, ChosenAttribute, Effect, EffectScope, PreventionAmount, RedirectionLifetime,
    ShieldKind, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PreventedHit};
use engine::types::game_state::{
    CastPaymentMode, CombatDamageAssignmentMode, DamageKind, GameRng, GameState, PayCostKind,
    PersistedGameState, PersistedRestoreFinalization, RandomDraw, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use rand::Rng;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const CIRCLE_RED: &str = "{1}: The next time a red source of your choice would deal damage to you this turn, prevent that damage.";
const CIRCLE_BLACK: &str = "{1}: The next time a black source of your choice would deal damage to you this turn, prevent that damage.";
const PILGRIM_OF_JUSTICE: &str = "Protection from red\n{W}, Sacrifice this creature: The next time a red source of your choice would deal damage this turn, prevent that damage.";
const PILGRIM_OF_VIRTUE: &str = "Protection from black\n{W}, Sacrifice this creature: The next time a black source of your choice would deal damage this turn, prevent that damage.";
const CIRCLE_OF_SOLACE: &str = "As this enchantment enters, choose a creature type.\n{1}{W}: The next time a creature of the chosen type would deal damage to you this turn, prevent that damage.";
const MERCENARIES: &str = "{3}: The next time this creature would deal damage to you this turn, prevent that damage. Any player may activate this ability.";
const REVERSE_DAMAGE: &str = "The next time a source of your choice would deal damage to you this turn, prevent that damage. You gain life equal to the damage prevented this way.";
const BONE_MASK: &str = "{2}, {T}: The next time a source of your choice would deal damage to you this turn, prevent that damage. Exile cards from the top of your library equal to the damage prevented this way.";
const NEW_WAY_FORWARD: &str = "The next time a source of your choice would deal damage to you this turn, prevent that damage. When damage is prevented this way, New Way Forward deals that much damage to that source's controller and you draw that many cards.";
const DEFLECTING_PALM: &str = "The next time a source of your choice would deal damage to you this turn, prevent that damage. If damage is prevented this way, Deflecting Palm deals that much damage to that source's controller.";
const AWE_STRIKE: &str = "The next time target creature would deal damage this turn, prevent that damage. You gain life equal to the damage prevented this way.";
const FLICKER: &str =
    "Exile target nontoken permanent, then return it to the battlefield under its owner's control.";
const DESPERATE_GAMBIT: &str = "Choose a source you control and flip a coin. If you win the flip, the next time that source would deal damage this turn, it deals double that damage instead. If you lose the flip, the next time it would deal damage this turn, prevent that damage.";
const HEALING_GRACE: &str = "Prevent the next 3 damage that would be dealt to any target this turn by a source of your choice. You gain 3 life.";
const PAY_NO_HEED: &str = "Prevent all damage a source of your choice would deal this turn.";

const AVACYN: &str = "Flying, vigilance\n{1}{W}: Prevent all damage that would be dealt to another target creature this turn by sources of the color of your choice.\n{5}{W}{W}: Prevent all damage that would be dealt to target player or planeswalker this turn by sources of the color of your choice.";
const BURRENTON_FORGE_TENDER: &str = "Protection from red\nSacrifice this creature: Prevent all damage a red source of your choice would deal this turn.";
const AURIOK_REPLICA: &str = "{W}, Sacrifice this creature: Prevent all damage a source of your choice would deal to you this turn.";
const SHIELDMAGE_ADVOCATE: &str = "{T}: Return target card from an opponent's graveyard to their hand. Prevent all damage that would be dealt to any target this turn by a source of your choice.";
const RITHS_CHARM: &str = "Choose one —\n• Destroy target nonbasic land.\n• Create three 1/1 green Saproling creature tokens.\n• Prevent all damage a source of your choice would deal this turn.";
const SURGE_OF_SALVATION: &str = "You and permanents you control gain hexproof until end of turn. Prevent all damage that black and/or red sources would deal to creatures you control this turn.";
const RADIANT_KAVU: &str =
    "{R}{G}{W}: Prevent all combat damage blue creatures and black creatures would deal this turn.";
const ZEALOT_IL_VEC: &str = "Shadow (This creature can block or be blocked by only creatures with shadow.)\nWhenever this creature attacks and isn't blocked, you may have it deal 1 damage to target creature. If you do, prevent all combat damage this creature would deal this turn.";
const LOAFING_GIANT: &str = "Whenever this creature attacks or blocks, mill a card. If a land card was milled this way, prevent all combat damage this creature would deal this turn.";
const LUMINESCE: &str =
    "Prevent all damage that black sources and red sources would deal this turn.";

const MARTYRS_CAUSE: &str = "Sacrifice a creature: The next time a source of your choice would deal damage to any target this turn, prevent that damage.";
const SANCTUM_GUARDIAN: &str = "Sacrifice this creature: The next time a source of your choice would deal damage to any target this turn, prevent that damage.";
const HONORABLE_PASSAGE: &str = "The next time a source of your choice would deal damage to any target this turn, prevent that damage. If damage from a red source is prevented this way, Honorable Passage deals that much damage to the source's controller.";
const GREATER_REALM: &str = "{1}{W}: The next time a black or red source of your choice would deal damage to you this turn, prevent that damage.";
const STORY_CIRCLE: &str = "As this enchantment enters, choose a color.\n{W}: The next time a source of your choice of the chosen color would deal damage to you this turn, prevent that damage.";
const PRISMATIC_CIRCLE: &str = "Cumulative upkeep {1} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nAs this enchantment enters, choose a color.\n{1}: The next time a source of your choice of the chosen color would deal damage to you this turn, prevent that damage.";

const LIGHTNING_RUNNER: &str = "Double strike, haste\nWhenever this creature attacks, you get {E}{E} (two energy counters), then you may pay eight {E}. If you pay, untap all creatures you control, and after this phase, there is an additional combat phase.";
const FRONTLINE_STRATEGIST: &str = "Morph {W} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)\nWhen this creature is turned face up, prevent all combat damage non-Soldier creatures would deal this turn.";

const URZAS_SCIENCE_FAIR_PROJECT: &str = "{2}: Roll a six-sided die. This creature gets the indicated result.\n1 — It gets -2/-2 until end of turn.\n2 — Prevent all combat damage it would deal this turn.\n3 — It gains vigilance until end of turn.\n4 — It gains first strike until end of turn.\n5 — It gains flying until end of turn.\n6 — It gets +2/+2 until end of turn.";
const MOGG_FANATIC: &str = "Sacrifice this creature: It deals 1 damage to any target.";
const MOONLACE: &str = "Target spell or permanent becomes colorless.";
const MAZE_OF_ITH: &str = "{T}: Untap target attacking creature. Prevent all combat damage that would be dealt to and dealt by that creature this turn.";
const FERVOR: &str = "Creatures you control have haste. (They can attack and {T} as soon as they come under your control.)";
const PYROHEMIA: &str = "At the beginning of the end step, if no creatures are on the battlefield, sacrifice this enchantment.\n{R}: This enchantment deals 1 damage to each creature and each player.";
const PESTILENCE: &str = "At the beginning of the end step, if no creatures are on the battlefield, sacrifice this enchantment.\n{B}: This enchantment deals 1 damage to each creature and each player.";
const CRYPT_RATS: &str = "{X}: This creature deals X damage to each creature and each player. Spend only black mana on X.";
const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const INVASION_OF_SHANDALAR: &str = "(As a Siege enters, choose an opponent to protect it. You and others can attack it. When it's defeated, exile it, then cast it transformed.)\nWhen this Siege enters, return up to three target permanent cards from your graveyard to your hand.";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";

// ---------------------------------------------------------------------------
// Board and driver
// ---------------------------------------------------------------------------

/// Three players in P0's precombat main phase, each with cards left to draw.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Filler A", "Filler B", "Filler C", "Filler D"]);
    }
    scenario
}

fn pyrohemia(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(controller, "Pyrohemia", PYROHEMIA)
        .with_color(vec![ManaColor::Red])
        .id()
}

fn pestilence(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P1, "Pestilence", PESTILENCE)
        .with_color(vec![ManaColor::Black])
        .id()
}

fn circle_red(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Circle of Protection: Red", CIRCLE_RED)
        .id()
}

/// MTGJSON lists "Protection" as a keyword; without it the parser does not read the first
/// line as one, and the activated ability is no longer ability 0.
fn pilgrim(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_creature(P0, name, 1, 3)
        .from_oracle_text_with_keywords(&["Protection"], text)
        .id()
}

fn red_instant(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_color(vec![ManaColor::Red])
        .id()
}

fn charging_monstrosaur(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P1, "Charging Monstrosaur", 5, 5)
        .from_oracle_text_with_keywords(&["Trample", "Haste"], "Trample, haste")
        .with_color(vec![ManaColor::Red])
        .id()
}

fn boros_swiftblade(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P1, "Boros Swiftblade", 1, 2)
        .from_oracle_text_with_keywords(&["Double strike"], "Double strike")
        .with_color(vec![ManaColor::Red, ManaColor::White])
        .id()
}

/// Make it `player`'s precombat main phase, before anything has happened in it.
fn start_main_of(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, color: ManaType, count: usize) {
    for _ in 0..count {
        let unit = ManaUnit::new(color, ObjectId(0), false, vec![]);
        assert!(runner.state_mut().add_mana_to_pool(player, unit).is_some());
    }
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    let label = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{label}: {error:?}"))
        .events
}

/// Pass until `player` holds priority. The stack must not change on the way.
fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    let depth = runner.state().stack.len();
    for _ in 0..3 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                act(runner, GameAction::PassPriority);
            }
            ref other => panic!("expected priority, got {other:?}"),
        }
        assert_eq!(runner.state().stack.len(), depth);
    }
    panic!("{player:?} never got priority");
}

/// Put the first activated ability of `source` on the stack.
fn announce(runner: &mut GameRunner, player: PlayerId, source: ObjectId) {
    give_priority(runner, player);
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

/// Resolve the top of the stack, or stop at the choice it asks for.
fn resolve_top(runner: &mut GameRunner) -> Vec<GameEvent> {
    let top = runner.state().stack.back().expect("nothing to resolve").id;
    let mut events = Vec::new();
    for _ in 0..3 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        events.extend(act(runner, GameAction::PassPriority));
        if runner.state().stack.iter().all(|entry| entry.id != top)
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
    }
    panic!("the top of the stack never resolved");
}

/// The active player has priority and nothing is on the stack.
fn assert_quiet(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == state.active_player),
        "got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "got {:?}", state.stack);
}

/// P0 is asked for the damage source and names `source`.
fn choose_source(runner: &mut GameRunner, source: ObjectId) -> Vec<GameEvent> {
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a source choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert!(options.contains(&source), "offered {options:?}");
    let events = act(runner, GameAction::ChooseDamageSource { source });
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    events
}

/// P0 activates `shield` for `mana` white mana, naming `source`.
fn shield_against(runner: &mut GameRunner, shield: ObjectId, mana: usize, source: ObjectId) {
    add_mana(runner, P0, ManaType::White, mana);
    announce(runner, P0, shield);
    resolve_top(runner);
    choose_source(runner, source);
}

/// P0 casts `spell`, which asks for a source, naming `source`.
fn cast_shield(runner: &mut GameRunner, spell: ObjectId, source: ObjectId) {
    give_priority(runner, P0);
    runner.cast(spell).commit();
    resolve_top(runner);
    choose_source(runner, source);
}

/// Activate a one-mana sweeper and resolve it, or stop at the choice its damage asks for.
fn sweep(
    runner: &mut GameRunner,
    controller: PlayerId,
    sweeper: ObjectId,
    color: ManaType,
) -> Vec<GameEvent> {
    add_mana(runner, controller, color, 1);
    announce(runner, controller, sweeper);
    resolve_top(runner)
}

/// One whole Pyrohemia activation by P1.
fn pyrohemia_hit(runner: &mut GameRunner, source: ObjectId) {
    sweep(runner, P1, source, ManaType::Red);
    assert_quiet(runner);
}

/// One whole Pestilence activation by P1.
fn pestilence_hit(runner: &mut GameRunner, source: ObjectId) {
    sweep(runner, P1, source, ManaType::Black);
    assert_quiet(runner);
}

/// The attackers attack P0 and deal their combat damage. Stops at an unexpected choice, which
/// the caller must answer or assert away.
fn attack_p0(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocks: &[(ObjectId, ObjectId)],
) -> Vec<GameEvent> {
    let mut events = Vec::new();
    let mut attacked = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { player, .. } => {
                assert_eq!(player, P1);
                assert!(!attacked);
                attacked = true;
                let attacks: Vec<_> = attackers
                    .iter()
                    .map(|&id| (id, AttackTarget::Player(P0)))
                    .collect();
                events.extend(
                    runner
                        .declare_attackers(&attacks)
                        .expect("declare the attack")
                        .events,
                );
            }
            WaitingFor::DeclareBlockers { player, .. } => {
                assert_eq!(player, P0);
                events.extend(
                    runner
                        .declare_blockers(blocks)
                        .expect("declare the blocks")
                        .events,
                );
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::CombatDamage => {
                assert!(attacked);
                events.extend(runner.pass_combat_damage_window());
                return events;
            }
            WaitingFor::Priority { .. } => {
                events.extend(act(runner, GameAction::PassPriority));
            }
            _ => return events,
        }
    }
    panic!("combat never reached its damage");
}

fn lives(runner: &GameRunner) -> [i32; 3] {
    [P0, P1, P2].map(|player| runner.life(player))
}

/// Make `object` a token, which stops existing once it leaves the battlefield (CR 111.7).
fn set_token(runner: &mut GameRunner, object: ObjectId, is_token: bool) {
    runner
        .state_mut()
        .objects
        .get_mut(&object)
        .expect("a live object")
        .is_token = is_token;
}

/// The kinds of the shields that are not used up, oldest first.
fn unspent(runner: &GameRunner) -> Vec<ShieldKind> {
    runner
        .state()
        .pending_damage_replacements
        .iter()
        .filter(|shield| !shield.is_consumed)
        .map(|shield| shield.shield_kind)
        .collect()
}

fn prevented(events: &[GameEvent]) -> u32 {
    events
        .iter()
        .map(|event| match event {
            GameEvent::DamagePrevented { amount, .. } => *amount,
            _ => 0,
        })
        .sum()
}

fn damage_on(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object].damage_marked(Reader::Outside)
}

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// Save the game and go on from the loaded copy.
fn reload(runner: GameRunner) -> GameRunner {
    let json = serde_json::to_string(runner.state()).expect("save");
    GameRunner::from_state(serde_json::from_str::<GameState>(&json).expect("load"))
}

/// Remove every `lifetime` key, as in a save made before the field existed.
fn strip_lifetime(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            let here = usize::from(map.remove("lifetime").is_some());
            here + map.values_mut().map(strip_lifetime).sum::<usize>()
        }
        serde_json::Value::Array(items) => items.iter_mut().map(strip_lifetime).sum(),
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// One event, then used up
// ---------------------------------------------------------------------------

#[test]
fn circle_prevents_the_next_hit_and_not_the_one_after() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = pyrohemia(&mut scenario, P1);
    let mut runner = scenario.build();

    shield_against(&mut runner, circle, 1, source);
    assert_quiet(&runner);
    assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 19, 19]);
    assert!(unspent(&runner).is_empty());

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [19, 18, 18]);
}

/// CR 514.2: an unused shield ends at cleanup. The creature keeps Pyrohemia on the battlefield.
#[test]
fn unused_circle_shield_ends_with_the_turn() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = pyrohemia(&mut scenario, P1);
    scenario.add_creature(P1, "Hill Giant", 3, 3);
    let mut runner = scenario.build();

    shield_against(&mut runner, circle, 1, source);
    assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);

    for _ in 0..64 {
        if runner.state().active_player == P1
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                act(&mut runner, GameAction::PassPriority);
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attack");
            }
            ref other => panic!("unexpected prompt while passing the turn: {other:?}"),
        }
    }
    assert_eq!(runner.state().active_player, P1);
    assert_quiet(&runner);
    assert!(runner.state().pending_damage_replacements.is_empty());

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [19, 19, 19]);
}

/// CR 616.1: two shields for one source are used one hit at a time; P0 picks which goes first.
#[test]
fn two_circle_shields_each_prevent_one_hit() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = pyrohemia(&mut scenario, P1);
    let mut runner = scenario.build();
    shield_against(&mut runner, circle, 1, source);
    shield_against(&mut runner, circle, 1, source);
    assert_eq!(unspent(&runner).len(), 2);

    sweep(&mut runner, P1, source, ManaType::Red);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    act(&mut runner, GameAction::ChooseReplacement { index: 0 });
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 19, 19]);
    assert_eq!(unspent(&runner).len(), 1);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 18, 18]);
    assert!(unspent(&runner).is_empty());

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [19, 17, 17]);
}

/// CR 609.7a: damage from another red source does not use up the shield.
#[test]
fn damage_from_another_source_leaves_the_shield() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = pyrohemia(&mut scenario, P1);
    let shock = red_instant(&mut scenario, P2, "Shock", SHOCK);
    let mut runner = scenario.build();
    shield_against(&mut runner, circle, 1, source);

    give_priority(&mut runner, P2);
    runner.cast(shock).target_player(P0).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [18, 20, 20]);
    assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [18, 19, 19]);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [17, 18, 18]);
}

/// CR 609.7a + CR 611.2a: "all damage a source of your choice would deal this turn" is not used
/// up, targets nothing, and stops only the chosen source.
#[test]
fn pay_no_heed_prevents_every_hit() {
    let mut scenario = board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    let other = pestilence(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    assert!(announced_targets(&runner).is_empty());
    resolve_top(&mut runner);
    choose_source(&mut runner, source);
    assert_quiet(&runner);

    for _ in 0..2 {
        pyrohemia_hit(&mut runner, source);
        assert_eq!(lives(&runner), [20, 20, 20]);
        assert_eq!(
            unspent(&runner),
            [ShieldKind::Prevention {
                amount: PreventionAmount::All
            }]
        );
    }
    pestilence_hit(&mut runner, other);
    assert_eq!(lives(&runner), [19, 19, 19]);
}

/// CR 615.7 + CR 616.1: with an amount shield and a "next time" shield on one Bolt, only the
/// one P0 applies is spent.
#[test]
fn only_the_chosen_of_two_different_shields_is_spent() {
    for pick_circle in [true, false] {
        let mut scenario = board();
        let circle = circle_red(&mut scenario);
        let grace = scenario
            .add_spell_to_hand_from_oracle(P0, "Healing Grace", true, HEALING_GRACE)
            .id();
        let bolt = red_instant(&mut scenario, P1, "Lightning Bolt", LIGHTNING_BOLT);
        let mut runner = scenario.build();

        give_priority(&mut runner, P1);
        runner.cast(bolt).target_player(P0).commit();
        give_priority(&mut runner, P0);
        runner.cast(grace).target_player(P0).commit();
        resolve_top(&mut runner);
        choose_source(&mut runner, bolt);
        assert_eq!(runner.life(P0), 23);
        shield_against(&mut runner, circle, 1, bolt);
        assert_eq!(runner.state().stack.len(), 1, "Lightning Bolt is waiting");

        resolve_top(&mut runner);
        let WaitingFor::ReplacementChoice {
            player: P0,
            candidate_count: 2,
            candidates,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("expected P0's order, got {:?}", runner.state().waiting_for);
        };
        let grace_index = candidates
            .iter()
            .position(|candidate| candidate.description.contains("Healing Grace"))
            .expect("Healing Grace is offered");
        let index = if pick_circle {
            1 - grace_index
        } else {
            grace_index
        };
        act(&mut runner, GameAction::ChooseReplacement { index });
        assert_quiet(&runner);
        assert_eq!(lives(&runner), [23, 20, 20]);
        assert_eq!(
            unspent(&runner),
            [if pick_circle {
                ShieldKind::Prevention {
                    amount: PreventionAmount::Next(3),
                }
            } else {
                ShieldKind::PreventionOneShot
            }]
        );
    }
}

// ---------------------------------------------------------------------------
// One event with several recipients
// ---------------------------------------------------------------------------

/// CR 608.2f + CR 615.8: Pilgrim of Virtue names no recipient, so it covers everything one
/// Pestilence activation would damage, and nothing of the next.
#[test]
fn pilgrim_covers_every_recipient_of_one_activation() {
    let mut scenario = board();
    let pilgrim = pilgrim(&mut scenario, "Pilgrim of Virtue", PILGRIM_OF_VIRTUE);
    let source = pestilence(&mut scenario);
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    shield_against(&mut runner, pilgrim, 1, source);
    assert_eq!(zone_of(&runner, pilgrim), Zone::Graveyard);

    sweep(&mut runner, P1, source, ManaType::Black);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(damage_on(&runner, giant), 0);
    assert!(unspent(&runner).is_empty());

    sweep(&mut runner, P1, source, ManaType::Black);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [19, 19, 19]);
    assert_eq!(damage_on(&runner, giant), 1);
}

/// CR 616.1: P0's choice between two shields does not split the event, even across a save.
#[test]
fn a_shield_choice_does_not_split_one_event() {
    let mut scenario = board();
    let circle = scenario
        .add_enchantment_from_oracle(P0, "Circle of Protection: Black", CIRCLE_BLACK)
        .id();
    let pilgrim = pilgrim(&mut scenario, "Pilgrim of Virtue", PILGRIM_OF_VIRTUE);
    let source = pestilence(&mut scenario);
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    shield_against(&mut runner, pilgrim, 1, source);
    shield_against(&mut runner, circle, 1, source);
    assert_eq!(unspent(&runner).len(), 2);

    let reports = |events: Vec<GameEvent>| {
        events
            .into_iter()
            .filter_map(|event| match event {
                GameEvent::DamagePrevented {
                    damage_batch_id,
                    target,
                    amount,
                    hits,
                    is_combat,
                    ..
                } => {
                    assert_eq!(amount, 1, "{target:?}");
                    assert_eq!(*is_combat.get(), Some(false), "{target:?}");
                    assert_eq!(
                        hits.get(),
                        &im::vector![PreventedHit {
                            source_id: source,
                            amount: 1,
                            kind: Some(DamageKind::Noncombat),
                            ended: Some(1),
                        }],
                        "{target:?}"
                    );
                    Some((target, damage_batch_id.into_inner()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    let mut first_events = sweep(&mut runner, P1, source, ManaType::Black);
    let first_batch_id = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the first sweep parked a replacement choice")
        .damage_batch_id
        .get()
        .expect("the parked replacement retained the batch id");
    assert_ne!(first_batch_id, 0);

    let mut runner = reload(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                candidate_count: 2,
                ..
            }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    // Candidates are listed oldest first: the Pilgrim's shield, then the Circle's.
    first_events.extend(act(&mut runner, GameAction::ChooseReplacement { index: 0 }));
    assert_quiet(&runner);
    let first_reports = reports(first_events);
    assert_eq!(first_reports.len(), 4, "{first_reports:?}");
    for target in [
        TargetRef::Player(P0),
        TargetRef::Player(P1),
        TargetRef::Player(P2),
        TargetRef::Object(giant),
    ] {
        assert!(
            first_reports
                .iter()
                .any(|(recipient, id)| *recipient == target && *id == Some(first_batch_id)),
            "missing report for {target:?} in batch {first_batch_id}: {first_reports:?}"
        );
    }

    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(damage_on(&runner, giant), 0);
    let left: Vec<_> = runner
        .state()
        .pending_damage_replacements
        .iter()
        .filter(|shield| !shield.is_consumed)
        .collect();
    assert_eq!(left.len(), 1);
    assert!(
        left[0].damage_target_filter.is_some(),
        "the Circle's shield, which protects only P0, is the one left"
    );

    let second_events = sweep(&mut runner, P1, source, ManaType::Black);
    assert_quiet(&runner);
    let second_reports = reports(second_events);
    let [(TargetRef::Player(P0), Some(second_batch_id))] = second_reports.as_slice() else {
        panic!("only P0 should have a prevention report with a batch id: {second_reports:?}");
    };
    assert_ne!(*second_batch_id, first_batch_id);
    assert_eq!(lives(&runner), [20, 19, 19]);
    assert_eq!(damage_on(&runner, giant), 1);
}

/// CR 615.5: Awe Strike's shield covers all of Crypt Rats' damage, the Rats included, and P0
/// gains the total.
#[test]
fn awe_strike_covers_every_recipient_of_a_sweeper() {
    for shielded in [true, false] {
        let mut scenario = board();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
            .id();
        let rats = scenario
            .add_creature_from_oracle(P1, "Crypt Rats", 1, 1, CRYPT_RATS)
            .with_color(vec![ManaColor::Black])
            .id();
        let mut runner = scenario.build();
        if shielded {
            runner.cast(spell).target_object(rats).commit();
            resolve_top(&mut runner);
            assert_quiet(&runner);
            assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);
        }

        add_mana(&mut runner, P1, ManaType::Black, 1);
        give_priority(&mut runner, P1);
        runner.activate(rats, 0).x(1).resolve();
        assert_quiet(&runner);
        if shielded {
            assert_eq!(lives(&runner), [24, 20, 20]);
            assert_eq!(zone_of(&runner, rats), Zone::Battlefield);
            assert_eq!(damage_on(&runner, rats), 0);
            assert!(unspent(&runner).is_empty());
        } else {
            assert_eq!(lives(&runner), [19, 19, 19]);
            assert_eq!(zone_of(&runner, rats), Zone::Graveyard);
        }
    }
}

/// CR 510.2: a trampler's damage to its blocker and to P0 is one event.
#[test]
fn pilgrim_covers_both_parts_of_trample_damage() {
    let mut scenario = board();
    let pilgrim = pilgrim(&mut scenario, "Pilgrim of Justice", PILGRIM_OF_JUSTICE);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let source = charging_monstrosaur(&mut scenario);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    shield_against(&mut runner, pilgrim, 1, source);
    assert_quiet(&runner);

    let mut events = attack_p0(&mut runner, &[source], &[(giant, source)]);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AssignCombatDamage {
                player: P1,
                total_damage: 5,
                ..
            }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    events.extend(act(
        &mut runner,
        GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments: vec![(giant, 3)],
            trample_damage: 2,
            controller_damage: 0,
        },
    ));
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(damage_on(&runner, giant), 0);
    assert_eq!(damage_on(&runner, source), 3, "the blocker's damage lands");
    assert_eq!(prevented(&events), 5);
    assert!(unspent(&runner).is_empty());
}

/// CR 702.4b: double strike deals damage in two events; the shield covers the first.
#[test]
fn circle_prevents_only_the_first_strike_of_double_strike() {
    for (shielded, life) in [(true, 19), (false, 18)] {
        let mut scenario = board();
        let circle = circle_red(&mut scenario);
        let source = boros_swiftblade(&mut scenario);
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        if shielded {
            shield_against(&mut runner, circle, 1, source);
        }
        let events = attack_p0(&mut runner, &[source], &[]);
        assert_quiet(&runner);
        assert_eq!(runner.life(P0), life);
        assert_eq!(prevented(&events), u32::from(shielded));
        assert!(unspent(&runner).is_empty());
    }
}

/// Circle of Solace names no single source, so with two attackers of the chosen type its shield
/// covers the damage of one of them. Which one is not asked today.
#[test]
fn circle_of_solace_covers_one_of_two_attackers() {
    let mut scenario = board();
    let circle = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Circle of Solace", CIRCLE_OF_SOLACE)
        .id();
    let raiders = [(); 2].map(|()| {
        scenario
            .add_creature_from_oracle(P1, "Goblin Raider", 2, 2, "This creature can't block.")
            .with_subtypes(vec!["Goblin", "Warrior"])
            .id()
    });
    let mut runner = scenario.build();
    runner.cast(circle).choose_option("Goblin").resolve();
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, circle), Zone::Battlefield);

    start_main_of(&mut runner, P1);
    add_mana(&mut runner, P0, ManaType::White, 2);
    announce(&mut runner, P0, circle);
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);

    let events = attack_p0(&mut runner, &raiders, &[]);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [18, 20, 20]);
    assert_eq!(prevented(&events), 2);
    assert!(unspent(&runner).is_empty());
}

// ---------------------------------------------------------------------------
// "Prevented this way" happens once
// ---------------------------------------------------------------------------

/// CR 615.5: the additional effects follow the one prevention, not each strike.
#[test]
fn reflected_damage_and_draws_happen_once_for_double_strike() {
    for (name, text, draws) in [
        ("New Way Forward", NEW_WAY_FORWARD, 1),
        ("Deflecting Palm", DEFLECTING_PALM, 0),
    ] {
        let mut scenario = board();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .id();
        let source = boros_swiftblade(&mut scenario);
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        cast_shield(&mut runner, spell, source);
        assert_quiet(&runner);
        assert_eq!(lives(&runner), [20, 20, 20], "{name}");
        assert!(runner.state().players[0].hand.is_empty(), "{name}");

        let events = attack_p0(&mut runner, &[source], &[]);
        assert_quiet(&runner);
        assert_eq!(lives(&runner), [19, 19, 20], "{name}");
        assert_eq!(prevented(&events), 1, "{name}");
        assert_eq!(runner.state().players[0].hand.len(), draws, "{name}");
    }
}

/// CR 615.5: Reverse Damage gains life when it prevents, not when it resolves.
#[test]
fn reverse_damage_gains_the_prevented_amount_once() {
    let mut scenario = board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Reverse Damage", true, REVERSE_DAMAGE)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    let mut runner = scenario.build();
    cast_shield(&mut runner, spell, source);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [21, 19, 19]);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 18, 18]);
}

/// Bone Mask's ruling: with too few cards in the library, the damage is still prevented and
/// all of them are exiled.
#[test]
fn bone_mask_exiles_what_the_library_has() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mask = scenario
        .add_artifact_from_oracle(P0, "Bone Mask", BONE_MASK)
        .id();
    let card = scenario.add_card_to_library_top(P0, "Filler A");
    let bolt = red_instant(&mut scenario, P1, "Lightning Bolt", LIGHTNING_BOLT);
    let mut runner = scenario.build();

    give_priority(&mut runner, P1);
    runner.cast(bolt).target_player(P0).commit();
    shield_against(&mut runner, mask, 2, bolt);
    assert_eq!(zone_of(&runner, card), Zone::Library);

    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(zone_of(&runner, bolt), Zone::Graveyard);
    assert_eq!(zone_of(&runner, card), Zone::Exile);
    assert!(!runner.state().players[0].is_eliminated);
}

// ---------------------------------------------------------------------------
// The chosen source is one object
// ---------------------------------------------------------------------------

/// CR 400.7: the returned Monstrosaur is a new object the shield does not name.
#[test]
fn a_blinked_source_is_no_longer_the_chosen_one() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = charging_monstrosaur(&mut scenario);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P1, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    shield_against(&mut runner, circle, 1, source);
    let before = runner.state().objects[&source].incarnation;

    runner.cast(cloudshift).target_object(source).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, source), Zone::Battlefield);
    assert!(runner.state().objects[&source].incarnation > before);

    let events = attack_p0(&mut runner, &[source], &[]);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [15, 20, 20]);
    assert_eq!(prevented(&events), 0);
}

/// CR 609.7a: a permanent spell chosen on the stack is still the source once it is a permanent.
#[test]
fn a_creature_spell_chosen_on_the_stack_is_covered_as_a_creature() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = scenario
        .add_creature_to_hand(P1, "Charging Monstrosaur", 5, 5)
        .from_oracle_text_with_keywords(&["Trample", "Haste"], "Trample, haste")
        .with_color(vec![ManaColor::Red])
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    runner.cast(source).commit();
    assert_eq!(zone_of(&runner, source), Zone::Stack);
    shield_against(&mut runner, circle, 1, source);
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, source), Zone::Battlefield);

    let events = attack_p0(&mut runner, &[source], &[]);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(prevented(&events), 5);
    assert!(unspent(&runner).is_empty());
}

/// CR 113.7a + CR 609.7a: a source that left before its ability resolved is still the source.
#[test]
fn a_source_that_died_before_its_ability_resolved_is_covered() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = scenario
        .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
        .with_color(vec![ManaColor::Red])
        .id();
    let bolt = red_instant(&mut scenario, P2, "Lightning Bolt", LIGHTNING_BOLT);
    let mut runner = scenario.build();

    announce(&mut runner, P1, source);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P1, .. }
    ));
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        },
    );
    shield_against(&mut runner, circle, 1, source);

    give_priority(&mut runner, P2);
    runner.cast(bolt).target_object(source).commit();
    resolve_top(&mut runner);
    assert_eq!(zone_of(&runner, source), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);

    let events = resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(prevented(&events), 1);
    assert!(unspent(&runner).is_empty());
}

/// Mercenaries names itself, so P0, who activated it, is asked for no source.
#[test]
fn mercenaries_shield_protects_its_activator_once() {
    let mut scenario = board();
    let source = scenario
        .add_creature_from_oracle(P1, "Mercenaries", 3, 3, MERCENARIES)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    add_mana(&mut runner, P0, ManaType::White, 3);
    announce(&mut runner, P0, source);
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);

    let events = attack_p0(&mut runner, &[source], &[]);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(prevented(&events), 3);
    assert!(unspent(&runner).is_empty());
}

// ---------------------------------------------------------------------------
// "To any target"
// ---------------------------------------------------------------------------

/// Turn the permanent into a Siege with four defense that `protector` protects.
fn make_siege(runner: &mut GameRunner, id: ObjectId, protector: PlayerId) {
    let object = runner.state_mut().objects.get_mut(&id).unwrap();
    object.card_types.core_types = vec![CoreType::Battle];
    object.card_types.subtypes = vec!["Siege".to_string()];
    object.base_card_types = object.card_types.clone();
    object.set_defense(Some(4));
    object.base_defense = Some(4);
    object
        .counters_mut(Reader::Outside)
        .insert(CounterType::Defense, 4);
    object
        .chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

/// P0 is asked for one target and names `target`. Returns everything that was offered.
fn choose_target(runner: &mut GameRunner, target: TargetRef) -> HashSet<TargetRef> {
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a target choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(target_slots.len(), 1);
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(target),
        },
    );
    target_slots[0].legal_targets.iter().cloned().collect()
}

/// The targets of the top object on the stack, which P0 has just finished announcing.
fn announced_targets(runner: &GameRunner) -> Vec<TargetRef> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    runner
        .state()
        .stack
        .last()
        .and_then(|entry| entry.ability())
        .map(|ability| ability.targets.clone())
        .expect("an ability on the stack")
}

/// CR 115.4: any target is a player, creature, planeswalker or battle. Only the one announced
/// is protected.
#[test]
fn martyrs_cause_protects_only_its_target() {
    let mut scenario = board();
    let cause = scenario
        .add_enchantment_from_oracle(P0, "Martyr's Cause", MARTYRS_CAUSE)
        .id();
    let lions = scenario.add_creature(P0, "Savannah Lions", 2, 1).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let jace = scenario
        .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .id();
    let siege = scenario
        .add_enchantment_from_oracle(P2, "Invasion of Shandalar", INVASION_OF_SHANDALAR)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    scenario.add_basic_land(P1, ManaColor::Red);
    let mut runner = scenario.build();
    make_siege(&mut runner, siege, P0);

    announce(&mut runner, P0, cause);
    let offered = choose_target(&mut runner, TargetRef::Player(P0));
    assert_eq!(
        offered,
        HashSet::from([
            TargetRef::Player(P0),
            TargetRef::Player(P1),
            TargetRef::Player(P2),
            TargetRef::Object(lions),
            TargetRef::Object(giant),
            TargetRef::Object(jace),
            TargetRef::Object(siege),
        ])
    );
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        choices,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the sacrifice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices, [lions]);
    act(&mut runner, GameAction::SelectCards { cards: vec![lions] });
    assert_eq!(zone_of(&runner, lions), Zone::Graveyard);
    assert_eq!(announced_targets(&runner), [TargetRef::Player(P0)]);

    resolve_top(&mut runner);
    choose_source(&mut runner, source);
    assert_quiet(&runner);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 19, 19]);
    assert_eq!(damage_on(&runner, giant), 1);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [19, 18, 18]);
    assert_eq!(damage_on(&runner, giant), 2);
}

/// CR 608.2b: with its only target gone, Sanctum Guardian's ability does not resolve: no source
/// is chosen and nobody is protected.
#[test]
fn sanctum_guardian_needs_its_target() {
    for returned in [false, true] {
        let mut scenario = board();
        let guardian = scenario
            .add_creature_from_oracle(P0, "Sanctum Guardian", 1, 4, SANCTUM_GUARDIAN)
            .id();
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(P2, "Unsummon", true, UNSUMMON)
            .id();
        let source = pyrohemia(&mut scenario, P1);
        let mut runner = scenario.build();

        announce(&mut runner, P0, guardian);
        choose_target(&mut runner, TargetRef::Object(giant));
        assert_eq!(zone_of(&runner, guardian), Zone::Graveyard);
        assert_eq!(announced_targets(&runner), [TargetRef::Object(giant)]);

        if returned {
            give_priority(&mut runner, P2);
            runner.cast(unsummon).target_object(giant).commit();
            resolve_top(&mut runner);
            assert_eq!(zone_of(&runner, giant), Zone::Hand);
            assert_eq!(runner.state().stack.len(), 1);
            resolve_top(&mut runner);
            assert_quiet(&runner);
            assert!(unspent(&runner).is_empty());
            pyrohemia_hit(&mut runner, source);
            assert_eq!(lives(&runner), [19, 19, 19]);
        } else {
            resolve_top(&mut runner);
            choose_source(&mut runner, source);
            assert_quiet(&runner);
            pyrohemia_hit(&mut runner, source);
            assert_eq!(lives(&runner), [19, 19, 19]);
            assert_eq!(damage_on(&runner, giant), 0);
            pyrohemia_hit(&mut runner, source);
            assert_eq!(damage_on(&runner, giant), 1);
        }
    }
}

/// Honorable Passage protects its target, and deals the prevented damage from a red source to
/// that source's controller.
#[test]
fn honorable_passage_protects_its_target() {
    let mut scenario = board();
    let passage = scenario
        .add_spell_to_hand_from_oracle(P0, "Honorable Passage", true, HONORABLE_PASSAGE)
        .id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let bolt = red_instant(&mut scenario, P1, "Lightning Bolt", LIGHTNING_BOLT);
    let mut runner = scenario.build();
    give_priority(&mut runner, P1);
    runner.cast(bolt).target_object(giant).commit();

    give_priority(&mut runner, P0);
    let card_id = runner.state().objects[&passage].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: passage,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    choose_target(&mut runner, TargetRef::Object(giant));
    assert_eq!(announced_targets(&runner), [TargetRef::Object(giant)]);
    resolve_top(&mut runner);
    choose_source(&mut runner, bolt);
    assert_eq!(runner.state().stack.len(), 1, "Lightning Bolt is waiting");
    assert_eq!(lives(&runner), [20, 20, 20]);

    let events = resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, bolt), Zone::Graveyard);
    assert_eq!(prevented(&events), 3);
    assert_eq!(damage_on(&runner, giant), 0);
    assert_eq!(lives(&runner), [20, 17, 20]);
}

// ---------------------------------------------------------------------------
// The color of the source
// ---------------------------------------------------------------------------

/// The damage sources P0 is offered.
fn offered_sources(runner: &GameRunner) -> HashSet<ObjectId> {
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a source choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    options.into_iter().collect()
}

/// CR 609.7a: a black or a red source may be chosen, no other, and only that one is stopped.
#[test]
fn greater_realm_offers_black_and_red_sources() {
    let mut scenario = board();
    let realm = scenario
        .add_enchantment_from_oracle(P0, "Greater Realm of Preservation", GREATER_REALM)
        .with_color(vec![ManaColor::White])
        .id();
    let red = pyrohemia(&mut scenario, P1);
    let black = pestilence(&mut scenario);
    scenario
        .add_creature(P1, "Savannah Lions", 2, 1)
        .with_color(vec![ManaColor::White]);
    let mut runner = scenario.build();

    add_mana(&mut runner, P0, ManaType::White, 2);
    announce(&mut runner, P0, realm);
    resolve_top(&mut runner);
    assert_eq!(offered_sources(&runner), HashSet::from([red, black]));
    choose_source(&mut runner, red);
    assert_quiet(&runner);

    pyrohemia_hit(&mut runner, red);
    assert_eq!(lives(&runner), [20, 19, 19]);
    pyrohemia_hit(&mut runner, red);
    assert_eq!(lives(&runner), [19, 18, 18]);
    sweep(&mut runner, P1, black, ManaType::Black);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [18, 17, 17]);
}

/// P0 casts `circle` and chooses `color` as it enters.
fn cast_circle(runner: &mut GameRunner, circle: ObjectId, color: &str) {
    runner.cast(circle).commit();
    resolve_top(runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::Color { .. },
                ..
            }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    act(
        runner,
        GameAction::ChooseOption {
            choice: color.to_string(),
        },
    );
    assert_quiet(runner);
    assert_eq!(zone_of(runner, circle), Zone::Battlefield);
}

/// CR 607.2d: only sources of the color chosen for the enchantment may be chosen.
#[test]
fn chosen_color_circles_offer_sources_of_that_color() {
    let story: (&str, &[&str], &str) = ("Story Circle", &[], STORY_CIRCLE);
    let prismatic: (&str, &[&str], &str) =
        ("Prismatic Circle", &["Cumulative upkeep"], PRISMATIC_CIRCLE);
    for (name, keywords, text) in [story, prismatic] {
        for color in ["Red", "Blue"] {
            let mut scenario = board();
            let circle = scenario
                .add_spell_to_hand(P0, name, true)
                .as_enchantment()
                .from_oracle_text_with_keywords(keywords, text)
                .with_color(vec![ManaColor::White])
                .id();
            let red = pyrohemia(&mut scenario, P1);
            let blue = scenario
                .add_creature(P1, "Coral Merfolk", 2, 1)
                .with_color(vec![ManaColor::Blue])
                .id();
            let mut runner = scenario.build();
            cast_circle(&mut runner, circle, color);

            add_mana(&mut runner, P0, ManaType::White, 1);
            announce(&mut runner, P0, circle);
            resolve_top(&mut runner);
            let source = if color == "Red" { red } else { blue };
            assert_eq!(
                offered_sources(&runner),
                HashSet::from([source]),
                "{name}: {color}"
            );
            choose_source(&mut runner, source);
            assert_quiet(&runner);

            let first = if color == "Red" { 20 } else { 19 };
            pyrohemia_hit(&mut runner, red);
            assert_eq!(lives(&runner), [first, 19, 19], "{name}: {color}");
            pyrohemia_hit(&mut runner, red);
            assert_eq!(lives(&runner), [first - 1, 18, 18], "{name}: {color}");
        }
    }
}

/// CR 113.7a + CR 608.2h: the color chosen for Story Circle is still known after it is destroyed,
/// also when it was a token copy that no longer exists.
#[test]
fn story_circle_destroyed_in_response_keeps_its_color() {
    for is_token in [false, true] {
        let mut scenario = board();
        let circle = scenario
            .add_enchantment_to_hand_from_oracle(P0, "Story Circle", STORY_CIRCLE)
            .with_color(vec![ManaColor::White])
            .id();
        let disenchant = scenario
            .add_spell_to_hand_from_oracle(P2, "Disenchant", true, DISENCHANT)
            .id();
        let red = pyrohemia(&mut scenario, P1);
        scenario
            .add_creature(P1, "Coral Merfolk", 2, 1)
            .with_color(vec![ManaColor::Blue]);
        let mut runner = scenario.build();
        cast_circle(&mut runner, circle, "Red");
        set_token(&mut runner, circle, is_token);

        add_mana(&mut runner, P0, ManaType::White, 1);
        announce(&mut runner, P0, circle);
        give_priority(&mut runner, P2);
        runner.cast(disenchant).target_object(circle).commit();
        resolve_top(&mut runner);
        assert_eq!(runner.state().objects.contains_key(&circle), !is_token);
        assert_eq!(runner.state().stack.len(), 1);

        resolve_top(&mut runner);
        assert_eq!(offered_sources(&runner), HashSet::from([red]));
        choose_source(&mut runner, red);
        assert_quiet(&runner);
        pyrohemia_hit(&mut runner, red);
        assert_eq!(lives(&runner), [20, 19, 19]);
        pyrohemia_hit(&mut runner, red);
        assert_eq!(lives(&runner), [19, 18, 18]);
    }
}

// ---------------------------------------------------------------------------
// Desperate Gambit
// ---------------------------------------------------------------------------

/// Whether each coin flipped in `events`, all by P0, was won.
fn flips(events: &[GameEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CoinFlipped { player_id, won, .. } => {
                assert_eq!(*player_id, P0);
                Some(*won)
            }
            _ => None,
        })
        .collect()
}

/// P0's Desperate Gambit on P0's own Pyrohemia, with every flip coming up `won`. The printed
/// text flips twice today, a separate defect, so the seed is one where the flips agree. After a
/// won first flip the second comes after the source choice.
fn gambit_on_pyrohemia(won: bool) -> (GameRunner, ObjectId, ObjectId) {
    for seed in 0..64 {
        let mut scenario = board();
        let gambit = red_instant(&mut scenario, P0, "Desperate Gambit", DESPERATE_GAMBIT);
        let source = pyrohemia(&mut scenario, P0);
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        scenario.add_spell_to_hand_from_oracle(P0, "Flicker", false, FLICKER);
        let mut runner = scenario.build();
        runner.state_mut().rng = GameRng::seed_from_u64(seed);
        // The printed text is read as announcing a target; the source is chosen later.
        runner.cast(gambit).target_player(P1).commit();
        let before = flips(&resolve_top(&mut runner));
        assert!(!before.is_empty(), "the coin is flipped before the choice");
        if before.contains(&!won) {
            continue;
        }
        let after = flips(&choose_source(&mut runner, source));
        if after.contains(&!won) {
            continue;
        }
        assert_quiet(&runner);
        return (runner, source, giant);
    }
    panic!("no seed in range gives flips that all agree on {won}");
}

#[test]
fn a_lost_gambit_prevents_one_whole_hit() {
    let (mut runner, source, giant) = gambit_on_pyrohemia(false);
    assert_eq!(unspent(&runner), [ShieldKind::PreventionOneShot]);

    sweep(&mut runner, P0, source, ManaType::Red);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(damage_on(&runner, giant), 0);

    sweep(&mut runner, P0, source, ManaType::Red);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [19, 19, 19]);
    assert_eq!(damage_on(&runner, giant), 1);
}

/// CR 608.2f + CR 700.1: the doubling, like the prevention, covers the whole event.
#[test]
fn a_won_gambit_doubles_one_whole_hit() {
    let (mut runner, source, giant) = gambit_on_pyrohemia(true);
    assert_eq!(unspent(&runner), [ShieldKind::DamageReplacementOneShot]);

    sweep(&mut runner, P0, source, ManaType::Red);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [18, 18, 18]);
    assert_eq!(damage_on(&runner, giant), 2);

    sweep(&mut runner, P0, source, ManaType::Red);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [17, 17, 17]);
}

/// CR 400.7: the chosen Pyrohemia left and came back as a new object, which is not doubled.
#[test]
fn a_won_gambit_does_not_follow_its_source_to_a_new_object() {
    let (mut runner, source, _) = gambit_on_pyrohemia(true);
    let flicker = *runner.state().players[0]
        .hand
        .iter()
        .find(|id| runner.state().objects[id].name == "Flicker")
        .expect("Flicker is in hand");
    runner.cast(flicker).target_object(source).commit();
    resolve_top(&mut runner);
    assert_eq!(zone_of(&runner, source), Zone::Battlefield);

    sweep(&mut runner, P0, source, ManaType::Red);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [19, 19, 19]);
}

// ---------------------------------------------------------------------------
// Saves
// ---------------------------------------------------------------------------

#[test]
fn an_installed_shield_survives_a_save_and_is_spent_once() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = pyrohemia(&mut scenario, P1);
    let mut runner = scenario.build();
    shield_against(&mut runner, circle, 1, source);
    assert_quiet(&runner);
    let mut runner = reload(runner);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 19, 19]);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [19, 18, 18]);
}

/// A save made before `lifetime` existed still loads and keeps its turn-long reading.
#[test]
fn a_save_without_a_lifetime_keeps_preventing_all_turn() {
    let mut scenario = board();
    let circle = circle_red(&mut scenario);
    let source = pyrohemia(&mut scenario, P1);
    let saved = scenario.build();
    let mut json: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(saved.state()).expect("save"))
            .expect("read the save");
    assert!(
        strip_lifetime(&mut json) > 0,
        "the Circle writes its lifetime"
    );
    let mut runner = GameRunner::from_state(
        serde_json::from_str::<GameState>(&json.to_string()).expect("load the old save"),
    );

    shield_against(&mut runner, circle, 1, source);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 19, 19]);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 18, 18]);
}

// ---------------------------------------------------------------------------
// All damage this turn from a chosen source
// ---------------------------------------------------------------------------

/// CR 115.4 + CR 609.7a + CR 615.7: Healing Grace's recipient is a target announced on casting
/// and its source is chosen on resolution, before the life is gained. Only that source spends
/// the shield.
#[test]
fn healing_grace_counts_only_the_chosen_source() {
    let mut scenario = board();
    let grace = scenario
        .add_spell_to_hand_from_oracle(P0, "Healing Grace", true, HEALING_GRACE)
        .id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let source = pyrohemia(&mut scenario, P1);
    let other = pestilence(&mut scenario);
    scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&grace].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: grace,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    let offered = choose_target(&mut runner, TargetRef::Player(P0));
    assert_eq!(
        offered,
        HashSet::from([
            TargetRef::Player(P0),
            TargetRef::Player(P1),
            TargetRef::Player(P2),
            TargetRef::Object(giant),
        ])
    );
    assert_eq!(announced_targets(&runner), [TargetRef::Player(P0)]);
    resolve_top(&mut runner);
    assert_eq!(runner.life(P0), 20, "the source is chosen first");
    choose_source(&mut runner, source);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [23, 20, 20]);

    pestilence_hit(&mut runner, other);
    assert_eq!(lives(&runner), [22, 19, 19]);
    for others in [18, 17, 16] {
        pyrohemia_hit(&mut runner, source);
        assert_eq!(lives(&runner), [22, others, others]);
    }
    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [21, 15, 15]);
}

/// CR 400.7: a chosen creature that leaves and returns is a new object Pay No Heed does not name.
#[test]
fn pay_no_heed_does_not_follow_a_blinked_source() {
    let mut scenario = board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let source = charging_monstrosaur(&mut scenario);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P1, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    cast_shield(&mut runner, spell, source);

    give_priority(&mut runner, P1);
    runner.cast(cloudshift).target_object(source).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);

    let events = attack_p0(&mut runner, &[source], &[]);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [15, 20, 20]);
    assert_eq!(prevented(&events), 0);
}

/// CR 609.7a: a creature spell chosen on the stack is still the source as a creature, for each
/// of its hits.
#[test]
fn pay_no_heed_follows_a_creature_spell_onto_the_battlefield() {
    let mut scenario = board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let source = scenario
        .add_creature_to_hand(P1, "Lightning Runner", 2, 2)
        .from_oracle_text_with_keywords(&["Double strike", "Haste"], LIGHTNING_RUNNER)
        .with_color(vec![ManaColor::Red])
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    runner.cast(source).commit();
    cast_shield(&mut runner, spell, source);
    assert_eq!(zone_of(&runner, source), Zone::Stack);
    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, source), Zone::Battlefield);

    let events = attack_p0_with_triggers(&mut runner, &[source], source);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [20, 20, 20]);
    assert_eq!(prevented(&events), 4, "2 for each strike");
}

fn mogg_fanatic(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P1, "Mogg Fanatic", 1, 1, MOGG_FANATIC)
        .with_subtypes(vec!["Goblin"])
        .with_color(vec![ManaColor::Red])
        .id()
}

/// P1 sacrifices `fanatic`, a Mogg Fanatic, aiming its damage at `target`.
fn sacrifice_fanatic(runner: &mut GameRunner, fanatic: ObjectId, target: TargetRef) {
    give_priority(runner, P1);
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: fanatic,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P1, .. }
    ));
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(target),
        },
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert!(!runner.state().battlefield.contains(&fanatic));
}

/// P1 copies `creature` with the Heat Shimmer in hand.
fn heat_shimmer_token(runner: &mut GameRunner, shimmer: ObjectId, creature: ObjectId) -> ObjectId {
    add_mana(runner, P1, ManaType::Red, 3);
    runner.cast(shimmer).target_object(creature).commit();
    resolve_top(runner);
    let state = runner.state();
    let is_token = |id: &&ObjectId| state.objects[*id].is_token;
    *state
        .battlefield
        .iter()
        .find(is_token)
        .expect("Heat Shimmer makes a token")
}

/// P1 makes `permanent` colorless with a Moonlace from hand.
fn moonlace(runner: &mut GameRunner, spell: ObjectId, permanent: ObjectId) {
    give_priority(runner, P1);
    runner.cast(spell).target_object(permanent).commit();
    resolve_top(runner);
}

/// CR 609.7a: the source of an ability on the stack may be chosen "even if that object is no
/// longer in the zone it used to be in", for a turn-long shield and a "next time" one.
#[test]
fn a_sacrificed_source_with_its_ability_on_the_stack_can_be_chosen() {
    for (name, text) in [
        ("Pay No Heed", PAY_NO_HEED),
        ("Reverse Damage", REVERSE_DAMAGE),
        ("Deflecting Palm", DEFLECTING_PALM),
    ] {
        let mut scenario = board();
        let fanatic = mogg_fanatic(&mut scenario);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .id();
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);

        sacrifice_fanatic(&mut runner, fanatic, TargetRef::Player(P0));
        assert_eq!(zone_of(&runner, fanatic), Zone::Graveyard);
        let pending = runner.state().stack.back().expect("the ability").id;
        give_priority(&mut runner, P0);
        runner.cast(spell).commit();
        resolve_top(&mut runner);
        let offered = offered_sources(&runner);
        assert!(
            offered.contains(&pending) && !offered.contains(&fanatic),
            "{name}"
        );
        choose_source(&mut runner, pending);
        assert_eq!(runner.state().stack.len(), 1, "{name}");

        let events = resolve_top(&mut runner);
        assert_eq!(prevented(&events), 1, "{name}");
        assert_eq!(runner.life(P0), 20 + i32::from(name == "Reverse Damage"));
        assert_eq!(runner.life(P1), 20 - i32::from(name == "Deflecting Palm"));
    }
}

/// CR 400.7j + CR 609.7a: a card discarded to its own channel ability is the ability's source
/// from the graveyard, and it can be chosen there.
#[test]
fn a_channeled_source_can_be_chosen() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = board();
    let sniper = scenario.add_real_card(P1, "Twinshot Sniper", Zone::Hand, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    add_mana(&mut runner, P1, ManaType::Red, 2);
    announce(&mut runner, P1, sniper);
    let target = Some(TargetRef::Player(P0));
    act(&mut runner, GameAction::ChooseTarget { target });
    assert_eq!(zone_of(&runner, sniper), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);

    give_priority(&mut runner, P0);
    runner.cast(spell).commit();
    resolve_top(&mut runner);
    choose_source(&mut runner, sniper);
    let events = resolve_top(&mut runner);
    assert_eq!(prevented(&events), 2);
    assert_eq!(runner.life(P0), 20);
}

/// CR 400.7 + CR 609.7a: a creature that left with its ability on the stack and came back
/// is two sources. Each can be chosen, and only the damage of that one is prevented.
#[test]
fn a_blinked_source_and_the_one_whose_ability_is_pending_are_chosen_apart() {
    let shoot = |runner: &mut GameRunner, pyromancer, player| {
        announce(runner, P1, pyromancer);
        let target = Some(TargetRef::Player(player));
        act(runner, GameAction::ChooseTarget { target });
    };
    for choose_departed in [false, true] {
        let mut scenario = board();
        let pyromancer = scenario
            .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
            .id();
        scenario.add_enchantment_from_oracle(P1, "Fervor", FERVOR);
        let cloudshift = scenario
            .add_spell_to_hand_from_oracle(P1, "Cloudshift", true, CLOUDSHIFT)
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
            .id();
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);

        shoot(&mut runner, pyromancer, P0);
        let pending = runner.state().stack.back().expect("the ability").id;
        runner.cast(cloudshift).target_object(pyromancer).commit();
        resolve_top(&mut runner);
        assert_eq!(zone_of(&runner, pyromancer), Zone::Battlefield);

        give_priority(&mut runner, P0);
        runner.cast(spell).commit();
        resolve_top(&mut runner);
        let offered = offered_sources(&runner);
        assert!(offered.contains(&pyromancer) && offered.contains(&pending));
        choose_source(
            &mut runner,
            [pyromancer, pending][usize::from(choose_departed)],
        );

        let events = resolve_top(&mut runner);
        assert_eq!(prevented(&events), u32::from(choose_departed));
        assert_eq!(runner.life(P0), 20 - i32::from(!choose_departed));

        shoot(&mut runner, pyromancer, P2);
        let events = resolve_top(&mut runner);
        assert_eq!(prevented(&events), u32::from(!choose_departed));
        assert_eq!(runner.life(P2), 20 - i32::from(choose_departed));
    }
}

/// CR 400.7 + CR 608.2h + CR 707.2: a Clone that shot as Prodigal Pyromancer and then came
/// back as a copy of Hill Giant, or died and is Clone again in the graveyard. The choice
/// offers its ability on the stack, still named after the Pyromancer.
#[test]
fn a_departed_source_keeps_the_name_it_had() {
    let db = shared_card_db().expect("the committed card fixture");
    for (name, text) in [
        ("Cloudshift", CLOUDSHIFT),
        ("Lightning Bolt", LIGHTNING_BOLT),
    ] {
        let mut scenario = board();
        let pyromancer = scenario
            .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
            .id();
        let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
        scenario.add_enchantment_from_oracle(P1, "Fervor", FERVOR);
        let clone = scenario.add_real_card(P1, "Clone", Zone::Hand, db);
        let removal = scenario
            .add_spell_to_hand_from_oracle(P1, name, true, text)
            .id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
            .id();
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        let enter_as = |runner: &mut GameRunner, copied: ObjectId| {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P1, .. }
            ));
            act(runner, GameAction::ChooseReplacement { index: 0 });
            assert!(matches!(
                &runner.state().waiting_for,
                WaitingFor::CopyTargetChoice { player: P1, valid_targets, .. }
                    if valid_targets.contains(&copied)
            ));
            let target = Some(TargetRef::Object(copied));
            act(runner, GameAction::ChooseTarget { target });
        };

        add_mana(&mut runner, P1, ManaType::Blue, 4);
        runner.cast(clone).commit();
        resolve_top(&mut runner);
        enter_as(&mut runner, pyromancer);
        announce(&mut runner, P1, clone);
        let target = Some(TargetRef::Player(P0));
        act(&mut runner, GameAction::ChooseTarget { target });
        let pending = runner.state().stack.back().expect("the ability").id;
        runner.cast(removal).target_object(clone).commit();
        resolve_top(&mut runner);
        let returned = name == "Cloudshift";
        if returned {
            enter_as(&mut runner, giant);
        } else {
            assert_eq!(zone_of(&runner, clone), Zone::Graveyard);
        }
        let now = if returned { "Hill Giant" } else { "Clone" };
        assert_eq!(runner.state().objects[&clone].name, now);

        give_priority(&mut runner, P0);
        runner.cast(spell).commit();
        resolve_top(&mut runner);
        let offered = offered_sources(&runner);
        assert!(offered.contains(&pending));
        assert_eq!(offered.contains(&clone), returned);
        for viewer in [P0, P1] {
            let seen = filter_state_for_viewer(runner.state(), viewer);
            let row = &derive_views(&seen, Some(viewer)).stack_entry_details[&pending];
            assert_eq!(row.source_name, "Prodigal Pyromancer");
        }
        choose_source(&mut runner, pending);
        let events = resolve_top(&mut runner);
        assert_eq!(prevented(&events), 1);
        assert_eq!(runner.life(P0), 20);
    }
}

/// CR 400.2 + CR 609.7a: a source whose card went back to a hand can still be chosen. Its
/// ability stands for it, so the choice names no card in that hand.
#[test]
fn a_source_returned_to_hand_is_chosen_through_its_ability() {
    let mut scenario = board();
    let pyromancer = scenario
        .add_creature_from_oracle(P1, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    announce(&mut runner, P1, pyromancer);
    let target = Some(TargetRef::Player(P0));
    act(&mut runner, GameAction::ChooseTarget { target });
    let pending = runner.state().stack.back().expect("the ability").id;

    give_priority(&mut runner, P0);
    runner.cast(unsummon).target_object(pyromancer).commit();
    resolve_top(&mut runner);
    assert_eq!(zone_of(&runner, pyromancer), Zone::Hand);
    give_priority(&mut runner, P0);
    runner.cast(spell).commit();
    resolve_top(&mut runner);
    assert!(!offered_sources(&runner).contains(&pyromancer));
    choose_source(&mut runner, pending);

    let events = resolve_top(&mut runner);
    assert_eq!(prevented(&events), 1);
    assert_eq!(runner.life(P0), 20);
}

/// CR 400.2 + CR 608.2h: two sources that left for the same hand keep their names for the
/// opponent who chooses between them. The cards in that hand stay hidden.
#[test]
fn two_sources_returned_to_hand_are_told_apart_by_name() {
    let db = shared_card_db().expect("the committed card fixture");
    let names = ["Prodigal Pyromancer", "Prodigal Sorcerer"];
    let mut scenario = board();
    let sources = names.map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db));
    let evacuation = scenario.add_real_card(P1, "Evacuation", Zone::Hand, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    let pending = sources.map(|source| {
        announce(&mut runner, P1, source);
        let target = Some(TargetRef::Player(P0));
        act(&mut runner, GameAction::ChooseTarget { target });
        runner.state().stack.back().expect("the ability").id
    });
    add_mana(&mut runner, P1, ManaType::Blue, 5);
    runner.cast(evacuation).commit();
    resolve_top(&mut runner);
    for source in sources {
        assert_eq!(zone_of(&runner, source), Zone::Hand);
    }

    give_priority(&mut runner, P0);
    runner.cast(spell).commit();
    resolve_top(&mut runner);
    let offered = offered_sources(&runner);
    let seen = filter_state_for_viewer(runner.state(), P0);
    let views = derive_filtered_views(runner.state(), &seen, Some(P0));
    for ((name, source), ability) in names.into_iter().zip(sources).zip(pending) {
        assert!(offered.contains(&ability) && !offered.contains(&source));
        assert_eq!(views.departed_damage_source_names[&ability], name);
        assert_eq!(views.stack_entry_details[&ability].source_name, name);
        assert_eq!(seen.objects[&source].name, "Hidden Card");
    }
    choose_source(&mut runner, pending[0]);
    assert_eq!(prevented(&resolve_top(&mut runner)), 0, "the Sorcerer");
    assert_eq!(prevented(&resolve_top(&mut runner)), 1, "the Pyromancer");
    assert_eq!(runner.life(P0), 19);
}

/// CR 400.2 + CR 708.5: once a departed source has moved on to where the opponent can't tell which
/// card it is, neither its stack row nor its option says so: manifested from the hand, on top of
/// the library, or drawn from there. Choosing it still stops its damage.
#[test]
fn a_departed_source_that_the_opponent_lost_track_of_has_no_name() {
    let db = shared_card_db().expect("the committed card fixture");
    let name = "Prodigal Pyromancer";
    for (spells, manifested, ends) in [
        (vec!["Unsummon"], true, Zone::Battlefield),
        (vec!["Griptide"], false, Zone::Library),
        (vec!["Griptide", "Reach Through Mists"], false, Zone::Hand),
    ] {
        let mut scenario = board();
        let source = scenario.add_real_card(P1, name, Zone::Battlefield, db);
        let scroll = scenario.add_real_card(P1, "Scroll of Fate", Zone::Battlefield, db);
        let moves = spells
            .iter()
            .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
            .collect::<Vec<_>>();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
            .id();
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        announce(&mut runner, P1, source);
        let target = Some(TargetRef::Player(P0));
        act(&mut runner, GameAction::ChooseTarget { target });
        let ability = runner.state().stack.back().expect("the ability").id;

        add_mana(&mut runner, P1, ManaType::Blue, 5);
        for (index, card) in moves.into_iter().enumerate() {
            let cast = runner.cast(card);
            let cast = if index == 0 {
                cast.target_object(source)
            } else {
                cast
            };
            cast.commit();
            resolve_top(&mut runner);
        }
        if manifested {
            announce(&mut runner, P1, scroll);
            resolve_top(&mut runner);
            let cards = vec![source];
            act(&mut runner, GameAction::SelectCards { cards });
            assert!(runner.state().objects[&source].face_down);
        }
        assert_eq!(zone_of(&runner, source), ends);

        give_priority(&mut runner, P0);
        runner.cast(spell).commit();
        resolve_top(&mut runner);
        assert!(offered_sources(&runner).contains(&ability));
        // A library is hidden from its owner too.
        let owner = (ends != Zone::Library).then_some(name);
        for (viewer, told) in [(P0, None), (P1, owner)] {
            let seen = filter_state_for_viewer(runner.state(), viewer);
            let views = derive_filtered_views(runner.state(), &seen, Some(viewer));
            let option = views.departed_damage_source_names.get(&ability);
            assert_eq!(option.map(String::as_str), told, "{ends:?} {viewer:?}");
            let row = &views.stack_entry_details[&ability].source_name;
            assert_eq!(row == name, told.is_some(), "{ends:?} {viewer:?}: {row}");
        }
        choose_source(&mut runner, ability);
        assert_eq!(prevented(&resolve_top(&mut runner)), 1, "{ends:?}");
        assert_eq!(runner.life(P0), 20, "{ends:?}");
    }
}

/// CR 609.7a: "any object referred to by an object on the stack": the creature that Arcbond's
/// waiting trigger has deal the damage can be chosen once it has died, or has left and come
/// back (CR 400.7), and is the one that is stopped.
#[test]
fn a_departed_creature_that_a_trigger_names_can_be_chosen() {
    let db = shared_card_db().expect("the committed card fixture");
    for returned in [false, true] {
        for chooses_dealer in [true, false] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let name = ["Grizzly Bears", "Hill Giant"][usize::from(returned)];
            let creature = scenario.add_real_card(P1, name, Zone::Battlefield, db);
            let other = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
            let [arcbond, shock, cloudshift] = ["Arcbond", "Shock", "Cloudshift"]
                .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db));
            let spell = scenario
                .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
                .id();
            let mut runner = scenario.build();
            start_main_of(&mut runner, P1);
            add_mana(&mut runner, P1, ManaType::Red, 4);
            add_mana(&mut runner, P1, ManaType::White, 1);

            for cast in [arcbond, shock] {
                runner.cast(cast).target_object(creature).commit();
                resolve_top(&mut runner);
            }
            let trigger = runner.state().stack.back().expect("the trigger").id;
            if returned {
                runner.cast(cloudshift).target_object(creature).commit();
                resolve_top(&mut runner);
                assert_eq!(zone_of(&runner, creature), Zone::Battlefield);
            } else {
                assert_eq!(zone_of(&runner, creature), Zone::Graveyard);
            }

            give_priority(&mut runner, P0);
            runner.cast(spell).commit();
            resolve_top(&mut runner);
            let offered = offered_sources(&runner);
            assert!(offered.contains(&trigger));
            assert_eq!(offered.contains(&creature), returned);
            assert!(!offered.contains(&arcbond));
            let seen = filter_state_for_viewer(runner.state(), P0);
            let views = derive_filtered_views(runner.state(), &seen, Some(P0));
            assert_eq!(views.departed_damage_source_names[&trigger], name);
            assert_eq!(views.stack_entry_details[&trigger].source_name, "Arcbond");

            let decoy = if returned { creature } else { other };
            choose_source(&mut runner, if chooses_dealer { trigger } else { decoy });
            resolve_top(&mut runner);
            let dealt = if chooses_dealer { 0 } else { 2 };
            assert_eq!(runner.life(P0), 20 - dealt as i32);
            assert_eq!(runner.life(P1), 20 - dealt as i32);
            assert_eq!(damage_on(&runner, other), dealt);
        }
    }
}

/// CR 702.26d: a source that phases out with its ability on the stack is still the red object
/// dealing the damage, for a shield against a color and for one against a chosen source.
#[test]
fn a_phased_out_source_keeps_its_color() {
    let db = shared_card_db().expect("the committed card fixture");
    for (color, left) in [("Red", 20), ("Blue", 19), ("Circle", 20)] {
        let mut scenario = board();
        let avacyn = avacyn(&mut scenario);
        let circle = circle_red(&mut scenario);
        let pyromancer = scenario.add_real_card(P1, "Prodigal Pyromancer", Zone::Battlefield, db);
        let slip_out = scenario.add_real_card(P1, "Slip Out the Back", Zone::Hand, db);
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        announce(&mut runner, P1, pyromancer);
        let target = Some(TargetRef::Player(P0));
        act(&mut runner, GameAction::ChooseTarget { target });
        add_mana(&mut runner, P1, ManaType::Blue, 1);
        runner.cast(slip_out).target_object(pyromancer).commit();
        resolve_top(&mut runner);
        assert!(runner.state().objects[&pyromancer].is_phased_out());

        if color == "Circle" {
            shield_against(&mut runner, circle, 1, pyromancer);
        } else {
            activate_avacyn(&mut runner, avacyn, 1, TargetRef::Player(P0));
            resolve_top(&mut runner);
            choose_color(&mut runner, color);
        }
        let events = resolve_top(&mut runner);
        assert_eq!(prevented(&events) == 1, left == 20, "{color}");
        assert_eq!(runner.life(P0), left, "{color}");
    }
}

/// CR 111.7 + CR 609.7a: a token that has ceased to exist can still be chosen. There is no
/// object to show, so its ability stands for it.
#[test]
fn a_ceased_token_is_chosen_through_its_ability() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = board();
    let fanatic = mogg_fanatic(&mut scenario);
    let shimmer = scenario.add_real_card(P1, "Heat Shimmer", Zone::Hand, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    let token = heat_shimmer_token(&mut runner, shimmer, fanatic);
    sacrifice_fanatic(&mut runner, token, TargetRef::Player(P0));
    assert!(!runner.state().objects.contains_key(&token));
    let pending = runner.state().stack.back().expect("the ability").id;

    give_priority(&mut runner, P0);
    runner.cast(spell).commit();
    resolve_top(&mut runner);
    assert!(!offered_sources(&runner).contains(&token));
    let seen = filter_state_for_viewer(runner.state(), P0);
    let shown = derive_views(&seen, Some(P0)).stack_entry_details;
    assert_eq!(shown[&pending].source_name, "Mogg Fanatic");
    choose_source(&mut runner, pending);

    let events = resolve_top(&mut runner);
    assert_eq!(prevented(&events), 1);
    assert_eq!(runner.life(P0), 20);
}

/// CR 706.3a + CR 615.1a: a 2 on Urza's Science Fair Project prevents the combat damage the
/// Project itself would deal, not that of another attacker.
#[test]
fn urzas_science_fair_project_prevents_its_own_combat_damage_on_a_two() {
    let mut scenario = board();
    let project = scenario
        .add_creature_from_oracle(
            P1,
            "Urza's Science Fair Project",
            4,
            4,
            URZAS_SCIENCE_FAIR_PROJECT,
        )
        .id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    add_mana(&mut runner, P1, ManaType::Colorless, 2);
    announce(&mut runner, P1, project);
    let rolls_two = |seed: &u64| {
        let mut rng = GameRng::seed_from_u64(*seed);
        rng.draw(RandomDraw::Outcome).random_range(1..=6u8) == 2
    };
    let seed = (0..10_000).find(rolls_two).expect("some seed rolls a 2");
    runner.state_mut().rng_seed = seed;
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    let events = resolve_top(&mut runner);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::DieRolled {
            result: Some(2),
            ..
        }
    )));

    let events = attack_p0(&mut runner, &[project, giant], &[]);
    assert_eq!(prevented(&events), 4);
    assert_eq!(lives(&runner), [17, 20, 20]);
}

/// CR 609.7a + CR 609.7b: a departed source is offered by the color it last had.
#[test]
fn a_sacrificed_source_is_offered_by_its_last_known_color() {
    for colorless in [false, true] {
        let mut scenario = board();
        let tender = pilgrim(
            &mut scenario,
            "Burrenton Forge-Tender",
            BURRENTON_FORGE_TENDER,
        );
        let fanatic = mogg_fanatic(&mut scenario);
        let lace = scenario
            .add_spell_to_hand_from_oracle(P1, "Moonlace", true, MOONLACE)
            .id();
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        if colorless {
            moonlace(&mut runner, lace, fanatic);
        }

        sacrifice_fanatic(&mut runner, fanatic, TargetRef::Player(P0));
        let pending = runner.state().stack.back().expect("the ability").id;
        announce(&mut runner, P0, tender);
        resolve_top(&mut runner);
        if colorless {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "no red source is left to choose, got {:?}",
                runner.state().waiting_for
            );
        } else {
            assert_eq!(offered_sources(&runner), HashSet::from([pending]));
            choose_source(&mut runner, pending);
        }
        resolve_top(&mut runner);
        assert_eq!(runner.life(P0), 20 - i32::from(colorless));
    }
}

/// Kithkin Armor on Hill Giant, saved by v0.153.0 (see
/// `legacy_saves/v0_153_0_kithkin_armor.provenance`).
/// Frozen: never regenerate with a newer engine.
const RELEASED_KITHKIN_ARMOR: &[u8] =
    include_bytes!("../fixtures/legacy_saves/v0_153_0/kithkin_armor_attached.json.gz");

/// CR 115.10a: up to v0.154.0 Kithkin Armor's ability was written with a `Single` recipient
/// and no lifetime. A game saved then goes on without asking for a target the card does not
/// print, and its shield still answers to the chosen source. The card database does not hold
/// the Armor, so it plays on with the ability the release wrote.
#[test]
fn a_released_kithkin_armor_save_declares_no_target() {
    let db = shared_card_db().expect("the committed card fixture");
    let saved: serde_json::Value =
        serde_json::from_reader(flate2::read::GzDecoder::new(RELEASED_KITHKIN_ARMOR))
            .expect("decode the released save");
    let restored = serde_json::from_value::<PersistedGameState>(saved)
        .expect("read the released save")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the save is compatible")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("restore the save");
    let named = |name: &str| {
        *restored
            .battlefield
            .iter()
            .find(|id| restored.objects[id].name == name)
            .expect("saved on the battlefield")
    };
    let [armor, giant, source, other] =
        ["Kithkin Armor", "Hill Giant", "Pyrohemia", "Pestilence"].map(named);
    let released = restored.objects[&armor]
        .abilities
        .iter()
        .find_map(|ability| match &*ability.effect {
            Effect::PreventDamage {
                recipient_scope,
                lifetime,
                ..
            } => Some((*recipient_scope, *lifetime)),
            _ => None,
        });
    assert_eq!(
        released,
        Some((EffectScope::Single, RedirectionLifetime::Continuous)),
        "reach: the released shape"
    );
    let mut runner = GameRunner::from_state(restored);

    announce(&mut runner, P0, armor);
    assert!(announced_targets(&runner).is_empty());
    resolve_top(&mut runner);
    choose_source(&mut runner, source);
    assert_quiet(&runner);
    pyrohemia_hit(&mut runner, source);
    assert_eq!(damage_on(&runner, giant), 0);
    pestilence_hit(&mut runner, other);
    assert_eq!(damage_on(&runner, giant), 1);
}

/// CR 609.7a + CR 609.7b: Burrenton Forge-Tender offers red sources only, and covers everyone.
#[test]
fn burrenton_forge_tender_stops_one_red_source() {
    let mut scenario = board();
    let tender = pilgrim(
        &mut scenario,
        "Burrenton Forge-Tender",
        BURRENTON_FORGE_TENDER,
    );
    let red = pyrohemia(&mut scenario, P1);
    let black = pestilence(&mut scenario);
    let mut runner = scenario.build();

    announce(&mut runner, P0, tender);
    assert_eq!(zone_of(&runner, tender), Zone::Graveyard);
    resolve_top(&mut runner);
    assert_eq!(offered_sources(&runner), HashSet::from([red]));
    choose_source(&mut runner, red);
    assert_quiet(&runner);

    for _ in 0..2 {
        pyrohemia_hit(&mut runner, red);
        assert_eq!(lives(&runner), [20, 20, 20]);
    }
    pestilence_hit(&mut runner, black);
    assert_eq!(lives(&runner), [19, 19, 19]);
}

/// Auriok Replica protects its controller only.
#[test]
fn auriok_replica_protects_only_its_controller() {
    let mut scenario = board();
    let replica = scenario
        .add_creature_from_oracle(P0, "Auriok Replica", 2, 2, AURIOK_REPLICA)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    let other = pestilence(&mut scenario);
    let mut runner = scenario.build();

    shield_against(&mut runner, replica, 1, source);
    assert_quiet(&runner);
    for others in [19, 18] {
        pyrohemia_hit(&mut runner, source);
        assert_eq!(lives(&runner), [20, others, others]);
    }
    pestilence_hit(&mut runner, other);
    assert_eq!(lives(&runner), [19, 17, 17]);
}

/// CR 601.2c + CR 608.2c: Shieldmage Advocate announces two targets, a card and "any target".
/// The card is returned first, and the shield covers the second target.
#[test]
fn shieldmage_advocate_announces_both_targets() {
    let mut scenario = board();
    let advocate = scenario
        .add_creature_from_oracle(P0, "Shieldmage Advocate", 1, 3, SHIELDMAGE_ADVOCATE)
        .id();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let card = scenario
        .add_creature_to_graveyard(P1, "Savannah Lions", 2, 1)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    let other = pestilence(&mut scenario);
    let mut runner = scenario.build();

    announce(&mut runner, P0, advocate);
    for target in [TargetRef::Object(card), TargetRef::Object(giant)] {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(target),
            },
        );
    }
    assert_eq!(runner.state().stack.len(), 1);
    resolve_top(&mut runner);
    assert_eq!(zone_of(&runner, card), Zone::Hand);
    choose_source(&mut runner, source);
    assert_quiet(&runner);

    for _ in 0..2 {
        pyrohemia_hit(&mut runner, source);
        assert_eq!(damage_on(&runner, giant), 0);
    }
    assert_eq!(damage_on(&runner, advocate), 2);
    assert_eq!(lives(&runner), [18, 18, 18]);
    pestilence_hit(&mut runner, other);
    assert_eq!(damage_on(&runner, giant), 1);
}

/// CR 700.2: Rith's Charm asks for a source when its third mode resolves, and targets nothing.
#[test]
fn riths_charm_stops_only_the_chosen_source() {
    let mut scenario = board();
    let charm = scenario
        .add_spell_to_hand_from_oracle(P0, "Rith's Charm", true, RITHS_CHARM)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    let other = pestilence(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(charm).modes(&[2]).commit();
    assert!(announced_targets(&runner).is_empty());
    resolve_top(&mut runner);
    choose_source(&mut runner, source);
    assert_quiet(&runner);

    pyrohemia_hit(&mut runner, source);
    assert_eq!(lives(&runner), [20, 20, 20]);
    pestilence_hit(&mut runner, other);
    assert_eq!(lives(&runner), [19, 19, 19]);
}

// ---------------------------------------------------------------------------
// All damage this turn from sources of a color
// ---------------------------------------------------------------------------

fn avacyn(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Avacyn, Guardian Angel", 5, 4)
        .from_oracle_text_with_keywords(&["Flying", "Vigilance"], AVACYN)
        .with_color(vec![ManaColor::White])
        .id()
}

/// P0 activates one of Avacyn's two abilities, targeting `target`.
fn activate_avacyn(runner: &mut GameRunner, avacyn: ObjectId, index: usize, target: TargetRef) {
    add_mana(runner, P0, ManaType::White, [2, 7][index]);
    give_priority(runner, P0);
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: avacyn,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    choose_target(runner, target);
}

/// P0 is asked for a color and names `color`.
fn choose_color(runner: &mut GameRunner, color: &str) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::Color { .. },
                ..
            }
        ),
        "got {:?}",
        runner.state().waiting_for
    );
    act(
        runner,
        GameAction::ChooseOption {
            choice: color.to_string(),
        },
    );
}

/// CR 608.2d + CR 609.7: the color is chosen on resolution. Every source of that color is
/// stopped for the target, all turn; other colors and other recipients are not.
#[test]
fn avacyn_stops_only_the_chosen_color_for_her_target() {
    let mut scenario = board();
    let avacyn = avacyn(&mut scenario);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let other = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let red = [pyrohemia(&mut scenario, P1), pyrohemia(&mut scenario, P1)];
    let black = pestilence(&mut scenario);
    let mut runner = scenario.build();

    activate_avacyn(&mut runner, avacyn, 0, TargetRef::Object(giant));
    resolve_top(&mut runner);
    choose_color(&mut runner, "Red");
    assert_quiet(&runner);
    for source in red {
        pyrohemia_hit(&mut runner, source);
    }
    assert_eq!(damage_on(&runner, giant), 0);
    assert_eq!(damage_on(&runner, other), 2);
    assert_eq!(lives(&runner), [18, 18, 18]);
    pestilence_hit(&mut runner, black);
    assert_eq!(damage_on(&runner, giant), 1);

    activate_avacyn(&mut runner, avacyn, 1, TargetRef::Player(P0));
    resolve_top(&mut runner);
    choose_color(&mut runner, "Black");
    assert_quiet(&runner);
    pestilence_hit(&mut runner, black);
    assert_eq!(lives(&runner), [17, 16, 16]);
    assert_eq!(damage_on(&runner, giant), 2, "the first shield names red");
    pyrohemia_hit(&mut runner, red[0]);
    assert_eq!(lives(&runner), [16, 15, 15]);
    assert_eq!(damage_on(&runner, giant), 2);
}

/// CR 113.7a: the ability does not need Avacyn, or a token copy of her that no longer exists,
/// to know the color chosen as it resolves.
#[test]
fn avacyn_gone_in_response_still_stops_only_the_chosen_color() {
    for is_token in [false, true] {
        let mut scenario = board();
        let avacyn = avacyn(&mut scenario);
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        scenario.add_creature(P1, "Hill Giant", 3, 3);
        let red = pyrohemia(&mut scenario, P1);
        let black = pestilence(&mut scenario);
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
            .id();
        let mut runner = scenario.build();
        set_token(&mut runner, avacyn, is_token);

        activate_avacyn(&mut runner, avacyn, 0, TargetRef::Object(giant));
        give_priority(&mut runner, P1);
        runner.cast(unsummon).target_object(avacyn).commit();
        resolve_top(&mut runner);
        assert_eq!(runner.state().objects.contains_key(&avacyn), !is_token);
        assert_eq!(runner.state().stack.len(), 1);

        resolve_top(&mut runner);
        choose_color(&mut runner, "Red");
        assert_quiet(&runner);
        pyrohemia_hit(&mut runner, red);
        assert_eq!(damage_on(&runner, giant), 0, "token: {is_token}");
        pestilence_hit(&mut runner, black);
        assert_eq!(damage_on(&runner, giant), 1, "token: {is_token}");
    }
}

/// CR 111.7 + CR 609.7b: the shield asks a source that has left for the color it last had,
/// even a token that no longer exists, whether the shield is on a creature or on a player.
#[test]
fn avacyn_reads_the_last_color_of_a_sacrificed_token() {
    let db = shared_card_db().expect("the committed card fixture");
    for (ability, colorless) in [(0, false), (0, true), (1, false), (1, true)] {
        let mut scenario = board();
        let avacyn = avacyn(&mut scenario);
        let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let fanatic = mogg_fanatic(&mut scenario);
        let shimmer = scenario.add_real_card(P1, "Heat Shimmer", Zone::Hand, db);
        let lace = scenario
            .add_spell_to_hand_from_oracle(P1, "Moonlace", true, MOONLACE)
            .id();
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);
        let token = heat_shimmer_token(&mut runner, shimmer, fanatic);
        assert_eq!(runner.state().objects[&token].color, [ManaColor::Red]);

        let target = [TargetRef::Object(giant), TargetRef::Player(P0)][ability].clone();
        activate_avacyn(&mut runner, avacyn, ability, target.clone());
        resolve_top(&mut runner);
        choose_color(&mut runner, "Red");
        assert_quiet(&runner);
        if colorless {
            moonlace(&mut runner, lace, token);
        }

        sacrifice_fanatic(&mut runner, token, target);
        assert!(!runner.state().objects.contains_key(&token));
        let events = resolve_top(&mut runner);
        assert_quiet(&runner);
        assert_eq!(prevented(&events), u32::from(!colorless));
        let dealt = [
            damage_on(&runner, giant),
            (20 - runner.life(P0)).unsigned_abs(),
        ];
        assert_eq!(dealt[ability], u32::from(colorless));
        assert_eq!(dealt[1 - ability], 0);
    }
}

/// CR 607.5a: the color chosen for Avacyn's ability is not a linked choice of the card the
/// same permanent copies next. Lazav never entered as Voice of All, so its "chosen color" is
/// undefined and protects it from nothing.
#[test]
fn avacyn_choice_is_not_a_later_copys_linked_choice() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = board();
    let lazav = scenario.add_real_card(P0, "Lazav, the Multifarious", Zone::Battlefield, db);
    let avacyn = scenario.add_real_card(P0, "Avacyn, Guardian Angel", Zone::Graveyard, db);
    let voice = scenario.add_real_card(P0, "Voice of All", Zone::Graveyard, db);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    scenario.add_creature(P1, "Hill Giant", 3, 3);
    let red = pyrohemia(&mut scenario, P1);
    let mut runner = scenario.build();
    let become_copy = |runner: &mut GameRunner, card: ObjectId, mana_value: u32| {
        add_mana(runner, P0, ManaType::Colorless, mana_value as usize);
        give_priority(runner, P0);
        let ability = runner.state().objects[&lazav]
            .abilities
            .iter()
            .position(|ability| matches!(*ability.effect, Effect::BecomeCopy { .. }))
            .expect("Lazav keeps its copy ability");
        runner
            .activate(lazav, ability)
            .x(mana_value)
            .target_object(card)
            .resolve();
    };

    become_copy(&mut runner, avacyn, 5);
    activate_avacyn(&mut runner, lazav, 0, TargetRef::Object(giant));
    resolve_top(&mut runner);
    choose_color(&mut runner, "Red");
    assert_quiet(&runner);

    become_copy(&mut runner, voice, 4);
    assert_eq!(
        runner.state().objects[&lazav].card_types.subtypes,
        ["Angel"]
    );
    pyrohemia_hit(&mut runner, red);
    assert_eq!(damage_on(&runner, giant), 0, "the shield still names red");
    assert_eq!(damage_on(&runner, lazav), 1);
}

/// CR 609.7: Surge of Salvation stops black and red sources for its controller's creatures;
/// Luminesce stops them for everyone. Neither asks for anything.
#[test]
fn printed_black_and_red_sources_are_the_only_ones_stopped() {
    for (name, text, covers_everyone) in [
        ("Surge of Salvation", SURGE_OF_SALVATION, false),
        ("Luminesce", LUMINESCE, true),
    ] {
        let mut scenario = board();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .id();
        let mine = scenario.add_creature(P0, "Giant Spider", 2, 4).id();
        let theirs = scenario.add_creature(P2, "Giant Spider", 2, 4).id();
        let red = pyrohemia(&mut scenario, P1);
        let black = pestilence(&mut scenario);
        let green = scenario
            .add_enchantment_from_oracle(P1, "Pyrohemia", PYROHEMIA)
            .with_color(vec![ManaColor::Green])
            .id();
        let mut runner = scenario.build();
        runner.cast(spell).commit();
        assert!(announced_targets(&runner).is_empty(), "{name}");
        resolve_top(&mut runner);
        assert_quiet(&runner);

        pyrohemia_hit(&mut runner, red);
        pestilence_hit(&mut runner, black);
        assert_eq!(damage_on(&runner, mine), 0, "{name}");
        let dealt = if covers_everyone { 0 } else { 2 };
        assert_eq!(damage_on(&runner, theirs), dealt, "{name}");
        assert_eq!(lives(&runner), [20 - dealt as i32; 3], "{name}");

        pyrohemia_hit(&mut runner, green);
        assert_eq!(damage_on(&runner, mine), 1, "{name}");
        assert_eq!(damage_on(&runner, theirs), dealt + 1, "{name}");
        assert_eq!(lives(&runner), [19 - dealt as i32; 3], "{name}");
    }
}

/// CR 609.7b: Radiant Kavu stops combat damage from blue creatures and from black creatures, and
/// no other damage.
#[test]
fn radiant_kavu_stops_only_blue_and_black_creatures_in_combat() {
    let mut scenario = board();
    let kavu = scenario
        .add_creature_from_oracle(P0, "Radiant Kavu", 3, 3, RADIANT_KAVU)
        .id();
    let attackers = [
        ("Vizzerdrix", 6, 6, ManaColor::Blue),
        ("Walking Corpse", 2, 2, ManaColor::Black),
        ("Centaur Courser", 3, 3, ManaColor::Green),
    ]
    .map(|(name, power, toughness, color)| {
        scenario
            .add_creature(P1, name, power, toughness)
            .with_color(vec![color])
            .id()
    });
    let black = pestilence(&mut scenario);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);
    for color in [ManaType::Red, ManaType::Green, ManaType::White] {
        add_mana(&mut runner, P0, color, 1);
    }
    announce(&mut runner, P0, kavu);
    assert!(announced_targets(&runner).is_empty());
    resolve_top(&mut runner);
    assert_quiet(&runner);

    pestilence_hit(&mut runner, black);
    assert_eq!(lives(&runner), [19, 19, 19]);
    let events = attack_p0(&mut runner, &attackers, &[]);
    assert_quiet(&runner);
    assert_eq!(lives(&runner), [16, 19, 19]);
    assert_eq!(prevented(&events), 6 + 2);
}

// ---------------------------------------------------------------------------
// All combat damage this turn from the creature itself
// ---------------------------------------------------------------------------

/// P1 attacks P0 with `attackers`, naming `target` and accepting whatever a trigger offers.
fn attack_p0_with_triggers(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    target: ObjectId,
) -> Vec<GameEvent> {
    let mut events = attack_p0(runner, attackers, &[]);
    for _ in 0..24 {
        let action = match runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
            WaitingFor::OptionalEffectChoice { player: P1, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if runner.state().phase == Phase::CombatDamage => {
                events.extend(runner.pass_combat_damage_window());
                return events;
            }
            WaitingFor::Priority { .. } if runner.state().phase > Phase::CombatDamage => {
                return events;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            ref other => panic!("unexpected choice in combat: {other:?}"),
        };
        events.extend(act(runner, action));
    }
    panic!("combat never reached its damage");
}

/// CR 608.2c + CR 115.10a: Zealot il-Vec's shield names the Zealot as its source. The creature
/// its first sentence targets is not what the shield protects.
#[test]
fn zealot_il_vec_prevents_its_own_combat_damage() {
    let mut scenario = board();
    let zealot = scenario
        .add_creature(P1, "Zealot il-Vec", 1, 1)
        .from_oracle_text_with_keywords(&["Shadow"], ZEALOT_IL_VEC)
        .id();
    let other = scenario.add_creature(P1, "Savannah Lions", 2, 1).id();
    let giant = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);

    let events = attack_p0_with_triggers(&mut runner, &[zealot, other], giant);
    assert_eq!(damage_on(&runner, giant), 1);
    assert_eq!(lives(&runner), [18, 20, 20]);
    assert_eq!(prevented(&events), 1);
}

/// Loafing Giant holds back its own combat damage only when it milled a land.
#[test]
fn loafing_giant_prevents_its_own_combat_damage_after_milling_a_land() {
    for mills_land in [true, false] {
        let mut scenario = board();
        let giant = scenario
            .add_creature_from_oracle(P1, "Loafing Giant", 4, 6, LOAFING_GIANT)
            .id();
        let other = scenario.add_creature(P1, "Savannah Lions", 2, 1).id();
        if mills_land {
            scenario.add_land_to_library_top(P1, "Mountain");
        } else {
            scenario.add_creature_to_library_top(P1, "Hill Giant", 3, 3);
        }
        let mut runner = scenario.build();
        start_main_of(&mut runner, P1);

        let events = attack_p0_with_triggers(&mut runner, &[giant, other], giant);
        let (life, stopped) = if mills_land { (18, 4) } else { (14, 0) };
        assert_eq!(lives(&runner), [life, 20, 20], "land: {mills_land}");
        assert_eq!(prevented(&events), stopped, "land: {mills_land}");
    }
}

/// Pass, without blocks, until the main phase after this combat.
fn finish_combat(runner: &mut GameRunner) {
    for _ in 0..32 {
        if runner.state().phase == Phase::PostCombatMain {
            return;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            runner.declare_blockers(&[]).expect("declare no blocks");
        } else {
            act(runner, GameAction::PassPriority);
        }
    }
    panic!("combat never ended");
}

/// CR 400.7: after its shield is up, `creature` is blinked in P1's second main phase, and an
/// additional combat phase follows. The returned creature attacks with haste as a new object.
fn attack_again_after_a_blink(
    runner: &mut GameRunner,
    creature: ObjectId,
    cloudshift: ObjectId,
    assault: ObjectId,
) -> Vec<GameEvent> {
    finish_combat(runner);
    assert_quiet(runner);
    assert!(!unspent(runner).is_empty(), "the shield lasts all turn");
    runner.cast(cloudshift).target_object(creature).commit();
    resolve_top(runner);
    assert_eq!(zone_of(runner, creature), Zone::Battlefield);
    add_mana(runner, P1, ManaType::Red, 4);
    runner.cast(assault).commit();
    resolve_top(runner);
    attack_p0_with_triggers(runner, &[creature], creature)
}

/// CR 400.7: Loafing Giant's shield names the Giant that attacked, not the new object the card
/// becomes after a blink.
#[test]
fn loafing_giant_shield_does_not_follow_a_blinked_giant() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = board();
    let giant = scenario
        .add_creature_from_oracle(P1, "Loafing Giant", 4, 6, LOAFING_GIANT)
        .id();
    scenario.add_enchantment_from_oracle(P1, "Fervor", FERVOR);
    scenario.add_creature_to_library_top(P1, "Hill Giant", 3, 3);
    scenario.add_land_to_library_top(P1, "Mountain");
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P1, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let assault = scenario.add_real_card(P1, "Relentless Assault", Zone::Hand, db);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);

    let events = attack_p0_with_triggers(&mut runner, &[giant], giant);
    assert_eq!(prevented(&events), 4);
    assert_eq!(lives(&runner), [20, 20, 20]);

    let events = attack_again_after_a_blink(&mut runner, giant, cloudshift, assault);
    assert_eq!(prevented(&events), 0);
    assert_eq!(lives(&runner), [16, 20, 20]);
}

/// CR 400.7: the same holds for a shield that names a target as its source (Maze of Ith).
#[test]
fn maze_of_ith_shield_does_not_follow_a_blinked_attacker() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = board();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let maze = scenario
        .add_land_from_oracle(P0, "Maze of Ith", MAZE_OF_ITH)
        .id();
    scenario.add_enchantment_from_oracle(P1, "Fervor", FERVOR);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P1, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let assault = scenario.add_real_card(P1, "Relentless Assault", Zone::Hand, db);
    let mut runner = scenario.build();
    start_main_of(&mut runner, P1);

    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        assert!(runner.state().phase <= Phase::BeginCombat);
        act(&mut runner, GameAction::PassPriority);
    }
    runner
        .declare_attackers(&[(giant, AttackTarget::Player(P0))])
        .expect("declare the attack");
    announce(&mut runner, P0, maze);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        choose_target(&mut runner, TargetRef::Object(giant));
    }
    assert_eq!(announced_targets(&runner), [TargetRef::Object(giant)]);
    resolve_top(&mut runner);
    finish_combat(&mut runner);
    assert_eq!(lives(&runner), [20, 20, 20]);

    let events = attack_again_after_a_blink(&mut runner, giant, cloudshift, assault);
    assert_eq!(prevented(&events), 0);
    assert_eq!(lives(&runner), [17, 20, 20]);
}

/// CR 702.37e + CR 609.7b: Frontline Strategist, cast face down and turned face up in combat,
/// stops the combat damage of non-Soldier creatures only.
#[test]
fn frontline_strategist_turned_face_up_stops_non_soldiers() {
    let mut scenario = board();
    let strategist = scenario
        .add_creature_to_hand_from_oracle(P0, "Frontline Strategist", 1, 1, FRONTLINE_STRATEGIST)
        .with_subtypes(vec!["Human", "Soldier"])
        .id();
    let giant = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_subtypes(vec!["Giant"])
        .id();
    let vanguard = scenario
        .add_creature(P0, "Elite Vanguard", 2, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&strategist].card_id;
    add_mana(&mut runner, P0, ManaType::White, 3);
    act(
        &mut runner,
        GameAction::PlayFaceDown {
            object_id: strategist,
            card_id,
        },
    );
    resolve_top(&mut runner);
    assert!(runner.state().objects[&strategist].face_down);
    assert_eq!(zone_of(&runner, strategist), Zone::Battlefield);

    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ) {
        assert!(runner.state().phase <= Phase::BeginCombat);
        act(&mut runner, GameAction::PassPriority);
    }
    runner
        .declare_attackers(&[
            (giant, AttackTarget::Player(P1)),
            (vanguard, AttackTarget::Player(P1)),
        ])
        .expect("declare the attack");
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    add_mana(&mut runner, P0, ManaType::White, 1);
    give_priority(&mut runner, P0);
    act(
        &mut runner,
        GameAction::TurnFaceUp {
            object_id: strategist,
            x: Some(0),
        },
    );
    assert!(!runner.state().objects[&strategist].face_down);
    assert_eq!(runner.state().stack.len(), 1, "its trigger");
    resolve_top(&mut runner);

    finish_combat(&mut runner);
    assert_eq!(lives(&runner), [20, 18, 20]);
}
