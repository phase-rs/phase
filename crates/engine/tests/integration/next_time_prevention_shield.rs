//! CR 615.8: "The next time a source of your choice would deal damage ..., prevent that
//! damage" covers one damage event from that source, for every recipient it protects, and is
//! then used up. Damage from the source after that is dealt normally.
//!
//! P0 is protected, P1 controls the source and P2 only takes damage. Oracle texts are verbatim
//! from MTGJSON.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    ChoiceType, ChosenAttribute, PreventionAmount, ShieldKind, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PreventedHit};
use engine::types::game_state::{
    CastPaymentMode, CombatDamageAssignmentMode, DamageKind, GameRng, GameState, PayCostKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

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
const DESPERATE_GAMBIT: &str = "Choose a source you control and flip a coin. If you win the flip, the next time that source would deal damage this turn, it deals double that damage instead. If you lose the flip, the next time it would deal damage this turn, prevent that damage.";
const HEALING_GRACE: &str = "Prevent the next 3 damage that would be dealt to any target this turn by a source of your choice. You gain 3 life.";
const PAY_NO_HEED: &str = "Prevent all damage a source of your choice would deal this turn.";

const MARTYRS_CAUSE: &str = "Sacrifice a creature: The next time a source of your choice would deal damage to any target this turn, prevent that damage.";
const SANCTUM_GUARDIAN: &str = "Sacrifice this creature: The next time a source of your choice would deal damage to any target this turn, prevent that damage.";
const HONORABLE_PASSAGE: &str = "The next time a source of your choice would deal damage to any target this turn, prevent that damage. If damage from a red source is prevented this way, Honorable Passage deals that much damage to the source's controller.";
const GREATER_REALM: &str = "{1}{W}: The next time a black or red source of your choice would deal damage to you this turn, prevent that damage.";
const STORY_CIRCLE: &str = "As this enchantment enters, choose a color.\n{W}: The next time a source of your choice of the chosen color would deal damage to you this turn, prevent that damage.";
const PRISMATIC_CIRCLE: &str = "Cumulative upkeep {1} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nAs this enchantment enters, choose a color.\n{1}: The next time a source of your choice of the chosen color would deal damage to you this turn, prevent that damage.";

const PYROHEMIA: &str = "At the beginning of the end step, if no creatures are on the battlefield, sacrifice this enchantment.\n{R}: This enchantment deals 1 damage to each creature and each player.";
const PESTILENCE: &str = "At the beginning of the end step, if no creatures are on the battlefield, sacrifice this enchantment.\n{B}: This enchantment deals 1 damage to each creature and each player.";
const CRYPT_RATS: &str = "{X}: This creature deals X damage to each creature and each player. Spend only black mana on X.";
const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const PREY_UPON: &str = "Target creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";
const RIVALS_DUEL: &str = "Choose two target creatures that share no creature types. Those creatures fight each other. (Each deals damage equal to its power to the other.)";
const RABID_BITE: &str = "Target creature you control deals damage equal to its power to target creature you don't control.";
const AMBUSCADE: &str = "Target creature you control gets +1/+0 until end of turn. It deals damage equal to its power to target creature an opponent controls.";
const DIVINE_PRESENCE: &str = "If a source would deal 4 or more damage to a permanent or player, that source deals 3 damage to that permanent or player instead.";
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
    let depth = runner.state().stack.len();
    assert!(depth > 0, "nothing to resolve");
    let mut events = Vec::new();
    for _ in 0..3 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        events.extend(act(runner, GameAction::PassPriority));
        if runner.state().stack.len() < depth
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

/// The kinds of the shields that are not used up: those on players, oldest first, then those
/// on objects.
fn unspent(runner: &GameRunner) -> Vec<ShieldKind> {
    let state = runner.state();
    state
        .pending_damage_replacements
        .iter()
        .chain(
            state
                .objects
                .values()
                .flat_map(|object| object.replacement_definitions.as_slice()),
        )
        .filter(|shield| shield.shield_kind.is_shield() && !shield.is_consumed)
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

/// CR 611.2a: "all damage ... this turn" is not used up.
#[test]
fn pay_no_heed_prevents_every_hit() {
    let mut scenario = board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pay No Heed", true, PAY_NO_HEED)
        .id();
    let source = pyrohemia(&mut scenario, P1);
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    resolve_top(&mut runner);
    assert_quiet(&runner);

    for _ in 0..2 {
        pyrohemia_hit(&mut runner, source);
        assert_eq!(runner.life(P0), 20);
        assert_eq!(
            unspent(&runner),
            [ShieldKind::Prevention {
                amount: PreventionAmount::All
            }]
        );
    }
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

/// What each instruction of the top of the stack is forecast to act on.
fn forecast_nodes(runner: &GameRunner) -> Vec<Vec<TargetRef>> {
    let state = runner.state();
    let entry = state.stack.last().expect("something on the stack");
    stack_entry_node_reach(state, entry)
        .into_iter()
        .map(|node| node.acted_on)
        .collect()
}

/// Everything the top of the stack is forecast to act on.
fn forecast_recipients(runner: &GameRunner) -> Vec<TargetRef> {
    forecast_nodes(runner).concat()
}

/// CR 609.7a + CR 701.14a: a pending spell's or fighter's damage is forecast against a shield
/// for that source, as it is dealt.
#[test]
fn a_pending_hit_is_forecast_against_the_shield_for_its_source() {
    for fight in [false, true] {
        for shielded in [false, true] {
            let label = format!("fight: {fight}, shielded: {shielded}");
            let mut scenario = board();
            let cause = scenario
                .add_enchantment_from_oracle(P0, "Martyr's Cause", MARTYRS_CAUSE)
                .id();
            let lions = scenario.add_creature(P0, "Savannah Lions", 2, 1).id();
            let memnite = scenario.add_creature(P0, "Memnite", 1, 1).id();
            let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
            let shock = red_instant(&mut scenario, P1, "Shock", SHOCK);
            let prey = scenario
                .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
                .id();
            let mut runner = scenario.build();

            let (source, recipients) = if fight {
                runner.cast(prey).target_objects(&[lions, giant]).commit();
                (
                    giant,
                    vec![TargetRef::Object(lions), TargetRef::Object(giant)],
                )
            } else {
                give_priority(&mut runner, P1);
                runner.cast(shock).target_object(lions).commit();
                (shock, vec![TargetRef::Object(lions)])
            };
            assert_eq!(runner.state().stack.len(), 1, "{label}");
            assert_eq!(forecast_recipients(&runner), recipients, "{label}");

            if shielded {
                announce(&mut runner, P0, cause);
                choose_target(&mut runner, TargetRef::Object(lions));
                assert!(
                    matches!(
                        runner.state().waiting_for,
                        WaitingFor::PayCost {
                            player: P0,
                            kind: PayCostKind::Sacrifice,
                            ..
                        }
                    ),
                    "{label}: got {:?}",
                    runner.state().waiting_for
                );
                act(
                    &mut runner,
                    GameAction::SelectCards {
                        cards: vec![memnite],
                    },
                );
                resolve_top(&mut runner);
                choose_source(&mut runner, source);
                assert_eq!(runner.state().stack.len(), 1, "{label}");
                // A node that a replacement may apply to is not answered, so the fight's
                // other hit, on Hill Giant, is left out too.
                assert_eq!(
                    forecast_recipients(&runner),
                    Vec::<TargetRef>::new(),
                    "{label}"
                );
            }

            resolve_top(&mut runner);
            assert_quiet(&runner);
            let lions_zone = if shielded {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            };
            assert_eq!(zone_of(&runner, lions), lions_zone, "{label}");
            assert_eq!(
                damage_on(&runner, giant),
                if fight { 2 } else { 0 },
                "{label}"
            );
        }
    }
}

/// P0 activates Martyr's Cause, sacrificing `fodder`, to protect `protected` from `source`. The
/// spell it responds to still waits.
fn protect(
    runner: &mut GameRunner,
    cause: ObjectId,
    fodder: ObjectId,
    protected: ObjectId,
    source: ObjectId,
) {
    announce(runner, P0, cause);
    choose_target(runner, TargetRef::Object(protected));
    act(
        runner,
        GameAction::SelectCards {
            cards: vec![fodder],
        },
    );
    resolve_top(runner);
    choose_source(runner, source);
    assert_eq!(unspent(runner).len(), 1);
    assert_eq!(runner.state().stack.len(), 1);
}

/// A creature as (name, power, toughness, creature type).
type Creature = (&'static str, i32, i32, &'static str);
const SAVANNAH_LIONS: Creature = ("Savannah Lions", 2, 1, "Cat");
const ORNITHOPTER: Creature = ("Ornithopter", 0, 2, "Thopter");
const MEMNITE: Creature = ("Memnite", 1, 1, "Construct");
const FLYING_MEN: Creature = ("Flying Men", 1, 1, "Human");
const HILL_GIANT: Creature = ("Hill Giant", 3, 3, "Giant");
const RUMBLING_BALOTH: Creature = ("Rumbling Baloth", 4, 4, "Beast");

fn creature(scenario: &mut GameScenario, player: PlayerId, card: Creature) -> ObjectId {
    let (name, power, toughness, subtype) = card;
    scenario
        .add_creature(player, name, power, toughness)
        .with_subtypes(vec![subtype])
        .id()
}

/// P0's `spell` waits on the stack, aimed at P0's `mine` and then P1's `theirs`, with `enchantment`
/// and `fodder` on P0's battlefield. Returns (runner, mine, theirs, enchantment, fodder).
fn aimed_spell(
    (spell, text): (&str, &str),
    mine: Creature,
    theirs: Creature,
    enchantment: (&str, &str),
    fodder: Creature,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = board();
    let enchantment = scenario
        .add_enchantment_from_oracle(P0, enchantment.0, enchantment.1)
        .id();
    let mine = creature(&mut scenario, P0, mine);
    let fodder = creature(&mut scenario, P0, fodder);
    let theirs = creature(&mut scenario, P1, theirs);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, spell, false, text)
        .id();
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[mine, theirs]).commit();
    assert_eq!(runner.state().stack.len(), 1);
    (runner, mine, theirs, enchantment, fodder)
}

/// CR 120.8 + CR 701.14a: Ornithopter fights and deals no damage, so a shield for it has no event
/// to prevent: the forecast keeps both fighters and the shield stays.
fn assert_powerless_fighter_keeps_the_forecast(fight: (&str, &str)) {
    let (mut runner, lions, thopter, cause, memnite) = aimed_spell(
        fight,
        SAVANNAH_LIONS,
        ORNITHOPTER,
        ("Martyr's Cause", MARTYRS_CAUSE),
        MEMNITE,
    );
    let fighters = [TargetRef::Object(lions), TargetRef::Object(thopter)];
    assert_eq!(forecast_recipients(&runner), fighters, "before the shield");

    protect(&mut runner, cause, memnite, lions, thopter);
    assert_eq!(forecast_recipients(&runner), fighters, "with the shield");

    resolve_top(&mut runner);
    assert_quiet(&runner);
    assert_eq!(zone_of(&runner, thopter), Zone::Graveyard);
    assert_eq!(zone_of(&runner, lions), Zone::Battlefield);
    assert_eq!(damage_on(&runner, lions), 0);
    assert_eq!(unspent(&runner).len(), 1);
}

#[test]
fn prey_upon_against_a_powerless_creature_is_forecast_through_its_shield() {
    assert_powerless_fighter_keeps_the_forecast(("Prey Upon", PREY_UPON));
}

#[test]
fn rivals_duel_with_a_powerless_creature_is_forecast_through_its_shield() {
    assert_powerless_fighter_keeps_the_forecast(("Rivals' Duel", RIVALS_DUEL));
}

/// CR 120.8: Rabid Bite from a creature with 0 power deals no damage, so a shield for that
/// creature has nothing to prevent. With 1 power it does.
#[test]
fn rabid_bite_is_forecast_by_the_power_of_its_dealer() {
    for (dealer, blocked) in [(MEMNITE, true), (ORNITHOPTER, false)] {
        let label = dealer.0;
        let (mut runner, dealer, lions, cause, fodder) = aimed_spell(
            ("Rabid Bite", RABID_BITE),
            dealer,
            SAVANNAH_LIONS,
            ("Martyr's Cause", MARTYRS_CAUSE),
            FLYING_MEN,
        );
        let bitten = vec![TargetRef::Object(lions)];
        assert_eq!(forecast_recipients(&runner), bitten, "{label}: no shield");

        protect(&mut runner, cause, fodder, lions, dealer);
        let expected = if blocked { vec![] } else { bitten };
        assert_eq!(forecast_recipients(&runner), expected, "{label}: shield");

        resolve_top(&mut runner);
        assert_quiet(&runner);
        assert_eq!(zone_of(&runner, lions), Zone::Battlefield, "{label}");
        assert_eq!(damage_on(&runner, lions), 0, "{label}");
        assert_eq!(unspent(&runner).len(), usize::from(!blocked), "{label}");
    }
}

/// CR 608.2c + CR 608.2h: Ambuscade raises Ornithopter's power before it deals damage, so the
/// damage a shield would prevent is 1, not the 0 the board shows.
#[test]
fn ambuscade_from_a_powerless_creature_is_forecast_against_its_shield() {
    for shielded in [false, true] {
        let (mut runner, thopter, giant, cause, fodder) = aimed_spell(
            ("Ambuscade", AMBUSCADE),
            ORNITHOPTER,
            HILL_GIANT,
            ("Martyr's Cause", MARTYRS_CAUSE),
            FLYING_MEN,
        );
        let pumped = vec![TargetRef::Object(thopter)];
        let mut nodes = vec![pumped.clone(), vec![TargetRef::Object(giant)]];
        assert_eq!(forecast_nodes(&runner), nodes, "no shield yet");
        if shielded {
            protect(&mut runner, cause, fodder, giant, thopter);
            nodes = vec![pumped, vec![]];
            assert_eq!(forecast_nodes(&runner), nodes, "with the shield");
        }

        resolve_top(&mut runner);
        assert_quiet(&runner);
        assert_eq!(damage_on(&runner, giant), u32::from(!shielded));
        assert!(unspent(&runner).is_empty(), "shielded: {shielded}");
    }
}

/// CR 614.1: Divine Presence replaces a hit of 4 or more, so a pending spell is forecast against
/// the damage it would deal. A 3-power dealer is below that.
fn assert_divine_presence_reads_the_amount(spell: (&str, &str), dealer: Creature, fight: bool) {
    let (mut runner, mine, giant, _, _) = aimed_spell(
        spell,
        dealer,
        HILL_GIANT,
        ("Divine Presence", DIVINE_PRESENCE),
        MEMNITE,
    );
    let mut expected = Vec::new();
    if dealer.1 < 4 {
        expected.extend(fight.then_some(TargetRef::Object(mine)));
        expected.push(TargetRef::Object(giant));
    }
    assert_eq!(forecast_recipients(&runner), expected);

    let events = resolve_top(&mut runner);
    assert_quiet(&runner);
    let dealt: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt { target, amount, .. }
                if *target == TargetRef::Object(giant) =>
            {
                Some(*amount)
            }
            _ => None,
        })
        .collect();
    assert_eq!(dealt, [3]);
}

#[test]
fn divine_presence_leaves_three_damage_hits_forecast() {
    assert_divine_presence_reads_the_amount(("Prey Upon", PREY_UPON), HILL_GIANT, true);
    assert_divine_presence_reads_the_amount(("Rabid Bite", RABID_BITE), HILL_GIANT, false);
}

#[test]
fn divine_presence_applies_to_a_pending_four_power_fight() {
    assert_divine_presence_reads_the_amount(("Prey Upon", PREY_UPON), RUMBLING_BALOTH, true);
}

#[test]
fn divine_presence_applies_to_a_pending_four_power_bite() {
    assert_divine_presence_reads_the_amount(("Rabid Bite", RABID_BITE), RUMBLING_BALOTH, false);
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

/// CR 113.7a + CR 608.2h: the color chosen for Story Circle is still known after it is destroyed.
#[test]
fn story_circle_destroyed_in_response_keeps_its_color() {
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

    add_mana(&mut runner, P0, ManaType::White, 1);
    announce(&mut runner, P0, circle);
    give_priority(&mut runner, P2);
    runner.cast(disenchant).target_object(circle).commit();
    resolve_top(&mut runner);
    assert_eq!(zone_of(&runner, circle), Zone::Graveyard);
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
