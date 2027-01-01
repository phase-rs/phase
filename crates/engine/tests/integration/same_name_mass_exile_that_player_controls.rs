//! "<verb> target <object> an opponent controls and all <X> that player
//! controls with the same name as that <object>" — the mass conjunct's "that
//! player" is the targeted object's controller (CR 608.2c), read through
//! last-known information once the target has already been exiled (CR 608.2h).
//!
//! Before the fix the conjunct bound `ControllerRef::You`, so Legion's End and
//! Deputy of Detention exiled the CASTER's same-named permanents, and Legions
//! to Ashes ("all tokens …") did not parse at all. Deputy's "until this
//! creature leaves the battlefield" must also cover the mass conjunct (CR 610.3).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, DurationEvent, Effect, EffectOutcomeSignal, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const BANISHMENT: &str = "Flash\nWhen this enchantment enters, exile target nonland permanent an \
opponent controls and all other nonland permanents your opponents control with the same name as \
that permanent until this enchantment leaves the battlefield.";

const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";

const RITE_OF_REPLICATION: &str = "Kicker {5} (You may pay an additional {5} as you cast this \
spell.)\nCreate a token that's a copy of target creature. If this spell was kicked, create five \
of those tokens instead.";

/// A typed mass-only "until" fixture: the bounded zone move is the ROOT
/// `ChangeZoneAll` (no single-target `ChangeZone` above it), followed by an
/// "if you do" rider.
const MASS_UNTIL_HOST: &str = "When this creature enters, exile all creatures your opponents \
control until this creature leaves the battlefield. If you do, draw a card.";

// Typed fixtures for the CR 118.12 / CR 603.12 reader matrix. Each varies one
// axis of `MASS_UNTIL_HOST`: the rider connector, a "you may" on the move, an
// accepted optional instruction before it, or a population that includes the
// host itself.
const MASS_WHEN_YOU_DO: &str = "When this creature enters, exile all creatures your opponents \
control until this creature leaves the battlefield. When you do, draw a card.";
const OPTIONAL_MASS_IF_YOU_DO: &str = "When this creature enters, you may exile all creatures \
your opponents control until this creature leaves the battlefield. If you do, draw a card.";
const OPTIONAL_MASS_WHEN_YOU_DO: &str = "When this creature enters, you may exile all creatures \
your opponents control until this creature leaves the battlefield. When you do, draw a card.";
const INHERITED_MASS_IF_YOU_DO: &str = "When this creature enters, you may draw a card. If you \
do, exile all creatures your opponents control until this creature leaves the battlefield. If \
you do, draw a card.";
const SELF_EXILING_MASS_IF_YOU_DO: &str = "{0}: Exile all creatures until this creature leaves \
the battlefield. If you do, draw a card.";

const DARK_DEPTHS: &str = "Dark Depths enters with ten ice counters on it.\n{3}: Remove an ice \
counter from Dark Depths.\nWhen Dark Depths has no ice counters on it, sacrifice it. If you do, \
create Marit Lage, a legendary 20/20 black Avatar creature token with flying and indestructible.";

const LEGIONS_TO_ASHES: &str = "Exile target nonland permanent an opponent controls and all \
tokens that player controls with the same name as that permanent.";

const LEGIONS_END: &str = "Exile target creature an opponent controls with mana value 2 or less \
and all other creatures that player controls with the same name as that creature. Then that \
player reveals their hand and exiles all cards with that name from their hand and graveyard.";

// Verbatim Oracle text (Scryfall), mana cost {1}{W}{U}.
const DETENTION_SPHERE: &str = "When this enchantment enters, you may exile target nonland \
permanent not named Detention Sphere and all other permanents with the same name as that \
permanent.\nWhen this enchantment leaves the battlefield, return the exiled cards to the \
battlefield under their owner's control.";

const DEPUTY_OF_DETENTION: &str = "When this creature enters, exile target nonland permanent an \
opponent controls and all other nonland permanents that player controls with the same name as \
that permanent until this creature leaves the battlefield.";

const ERADICATE: &str = "Exile target nonblack creature. Search its controller's graveyard, hand, and \
library for all cards with the same name as that creature and exile them. Then that player shuffles.";

const QUINTORIUS: &str = "Spirits you control get +1/+0.\nWhenever one or more cards leave your \
graveyard, create a 3/2 red and white Spirit creature token.";

fn free() -> ManaCost {
    ManaCost::Cost {
        generic: 0,
        shards: vec![],
    }
}

fn make_token(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().is_token = true;
}

fn on_battlefield(state: &GameState, id: ObjectId) -> bool {
    state.battlefield.contains(&id)
}

fn named_on_battlefield(state: &GameState, player: PlayerId, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|o| o.controller == player && o.name == name)
        .count()
}

/// CR 111.1 + CR 201.2a + CR 608.2c: Legions to Ashes exiles the target and
/// every TOKEN its controller controls with that name — not that player's
/// same-named nontoken permanents, not other-named tokens, and never the
/// caster's tokens.
#[test]
fn legions_to_ashes_exiles_only_that_players_same_name_tokens() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let victim = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin_token = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let other_name_token = scenario.add_creature(P1, "Spirit", 1, 1).id();
    let nontoken_twin = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let my_token = scenario.add_creature(P0, "Soldier", 1, 1).id();

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Legions to Ashes", false, LEGIONS_TO_ASHES)
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    for token in [victim, twin_token, other_name_token, my_token] {
        make_token(&mut runner, token);
    }

    let outcome = runner.cast(spell).target_objects(&[victim]).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Legions to Ashes must resolve cleanly, got {:?}",
        outcome.final_waiting_for()
    );

    let state = runner.state();
    assert!(!on_battlefield(state, victim), "the target must be exiled");
    // Reach guard: the mass conjunct ran and exiled the opponent's same-name token.
    assert!(
        !on_battlefield(state, twin_token),
        "that player's same-name token must be exiled"
    );
    assert!(
        on_battlefield(state, my_token),
        "the caster's same-name token must stay: \"that player\" is the target's controller"
    );
    assert!(
        on_battlefield(state, nontoken_twin),
        "a same-name NONTOKEN permanent must stay (\"all tokens\")"
    );
    assert!(
        on_battlefield(state, other_name_token),
        "a token with a different name must stay"
    );
}

/// CR 608.2c: Legion's End exiles the target and that
/// player's same-name creatures; the caster's same-name creature is untouched.
#[test]
fn legions_end_spares_the_casters_same_name_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let twin = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mine = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();

    let hand_copy = scenario
        .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
        .id();
    let gy_copy = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let other_hand = scenario
        .add_creature_to_hand(P1, "Runeclaw Bear", 2, 2)
        .id();

    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Legion's End", false, LEGIONS_END)
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_objects(&[victim]).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Legion's End must resolve cleanly, got {:?}",
        outcome.final_waiting_for()
    );

    outcome.assert_zone(&[victim], Zone::Exile);
    // Reach guard: the mass conjunct exiled the opponent's other copy.
    outcome.assert_zone(&[twin], Zone::Exile);
    // Trailing instruction: reveals hand and exiles all cards with that name from hand and graveyard.
    outcome.assert_zone(&[hand_copy, gy_copy], Zone::Exile);
    outcome.assert_zone(&[other_hand], Zone::Hand);
    assert!(
        on_battlefield(runner.state(), mine),
        "the caster's same-name creature must stay on the battlefield"
    );
}

/// CR 610.3: Deputy of Detention's "until this creature leaves the
/// battlefield" covers the whole exile instruction, so the same-name mass
/// exile returns with the target when Deputy leaves.
#[test]
fn deputy_of_detention_returns_mass_exiled_permanents_when_it_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let victim = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let mine = scenario.add_creature(P0, "Soldier", 1, 1).id();

    let deputy = scenario
        .add_creature_to_hand_from_oracle(P0, "Deputy of Detention", 1, 3, DEPUTY_OF_DETENTION)
        .with_mana_cost(free())
        .id();
    let removal = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", false, "Destroy target creature.")
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(deputy).target_objects(&[victim]).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Deputy's ETB must resolve cleanly, got {:?}",
        outcome.final_waiting_for()
    );
    outcome.assert_zone(&[victim, twin], Zone::Exile);
    assert!(
        on_battlefield(runner.state(), mine),
        "the caster's same-name permanent must stay on the battlefield"
    );

    runner.cast(removal).target_objects(&[deputy]).resolve();
    assert!(
        !on_battlefield(runner.state(), deputy),
        "Deputy must have left the battlefield"
    );
    // CR 610.3: both exiled permanents return (as new objects, CR 400.7).
    assert_eq!(
        named_on_battlefield(runner.state(), P1, "Soldier"),
        2,
        "the target AND the mass-exiled same-name permanent must return"
    );
}

// --- Round 2: CR 610.3b refusal, copied names, controls -------------------

/// Cast `host` and drive it until its own ETB trigger waits on the stack
/// (choosing `target` for it when the trigger targets).
fn stage_etb(runner: &mut GameRunner, host: ObjectId, target: Option<ObjectId>) {
    let _ = runner.cast(host).commit();
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: target.map(TargetRef::Object),
                    })
                    .expect("choose the ETB target");
            }
            WaitingFor::Priority { .. } => {
                if host_trigger_on_stack(runner.state(), host) {
                    assert!(on_battlefield(runner.state(), host), "host entered");
                    return;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the host");
            }
            other => panic!("staging halted at {other:?}"),
        }
    }
    panic!("ETB staging bound exceeded");
}

fn host_trigger_on_stack(state: &GameState, host: ObjectId) -> bool {
    state.stack.iter().any(|entry| {
        entry.source_id == host && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
    })
}

fn settle(runner: &mut GameRunner) {
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("resolution halted at {other:?}"),
        }
    }
    panic!("resolution bound exceeded");
}

fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("{player:?} did not receive priority");
}

/// With the host's ETB waiting on the stack, `caster` removes the host in
/// response; the removal resolves first.
fn remove_host_in_response(
    runner: &mut GameRunner,
    caster: PlayerId,
    removal: ObjectId,
    host: ObjectId,
) {
    give_priority(runner, caster);
    let _ = runner.cast(removal).target_object(host).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Graveyard,
        "the removal must resolve before the ETB"
    );
    assert!(
        host_trigger_on_stack(runner.state(), host),
        "ETB still pending"
    );
}

/// The pending ETB's node latches for `SourceLeftBattlefield`, root first.
fn pending_etb_latches(state: &GameState, host: ObjectId) -> Vec<bool> {
    let ability = state
        .stack
        .iter()
        .find(|entry| entry.source_id == host)
        .and_then(|entry| entry.ability())
        .expect("pending ETB ability");
    std::iter::successors(Some(ability), |node| node.sub_ability.as_deref())
        .map(|node| {
            node.context
                .duration_events
                .contains(&DurationEvent::SourceLeftBattlefield)
        })
        .collect()
}

fn links_from(state: &GameState, host: ObjectId) -> usize {
    state
        .exile_links
        .iter()
        .filter(|link| link.source_id == host)
        .count()
}

fn hand_size(state: &GameState, player: PlayerId) -> usize {
    state
        .objects
        .values()
        .filter(|o| o.zone == Zone::Hand && o.owner == player)
        .count()
}

/// CR 610.3b: Deputy of Detention leaves before its ETB resolves, so neither
/// the target nor the same-name mass conjunct moves, and no return link is
/// installed. Each bounded node refuses on its OWN latch.
#[test]
fn deputy_of_detention_moves_nothing_when_it_left_before_its_etb_resolved() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let deputy = scenario
        .add_creature_to_hand_from_oracle(P0, "Deputy of Detention", 1, 3, DEPUTY_OF_DETENTION)
        .with_mana_cost(free())
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();

    stage_etb(&mut runner, deputy, Some(target));
    remove_host_in_response(&mut runner, P1, murder, deputy);
    // Reach guard: both bounded nodes (root exile, same-name mass exile)
    // latched the departure.
    assert_eq!(
        pending_etb_latches(runner.state(), deputy),
        vec![true, true]
    );

    settle(&mut runner);
    assert!(
        on_battlefield(runner.state(), target),
        "the target must stay"
    );
    assert!(
        on_battlefield(runner.state(), twin),
        "the same-name copy must stay"
    );
    assert_eq!(links_from(runner.state(), deputy), 0, "no return links");
}

/// CR 610.3b, three players: Banishment is destroyed before its ETB resolves,
/// so none of the opponents' same-name permanents moves.
#[test]
fn banishment_moves_nothing_in_three_player_when_it_left_first() {
    let mut scenario = GameScenario::new_n_player(3, 71);
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let other_opponent = scenario.add_creature(P2, "Soldier", 1, 1).id();
    let mine = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let banishment = scenario
        .add_spell_to_hand(P0, "Banishment", false)
        .as_enchantment()
        .from_oracle_text(BANISHMENT)
        .with_mana_cost(free())
        .id();
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();

    stage_etb(&mut runner, banishment, Some(target));
    remove_host_in_response(&mut runner, P0, disenchant, banishment);
    assert_eq!(
        pending_etb_latches(runner.state(), banishment),
        vec![true, true]
    );

    settle(&mut runner);
    for id in [target, twin, other_opponent, mine] {
        assert!(on_battlefield(runner.state(), id), "{id:?} must stay");
    }
    assert_eq!(links_from(runner.state(), banishment), 0, "no return links");
}

/// Control (CR 610.3 + CR 610.3c), three players: with Banishment alive, both
/// opponents' same-name permanents are exiled, the caster's is spared, and all
/// of them return under their owners' control when Banishment leaves.
#[test]
fn banishment_three_player_exiles_both_opponents_and_all_return() {
    let mut scenario = GameScenario::new_n_player(3, 71);
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let other_opponent = scenario.add_creature(P2, "Soldier", 1, 1).id();
    let mine = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let banishment = scenario
        .add_spell_to_hand(P0, "Banishment", false)
        .as_enchantment()
        .from_oracle_text(BANISHMENT)
        .with_mana_cost(free())
        .id();
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();

    stage_etb(&mut runner, banishment, Some(target));
    settle(&mut runner);
    for id in [target, twin, other_opponent] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Exile,
            "{id:?} exiled"
        );
    }
    assert!(
        on_battlefield(runner.state(), mine),
        "the caster's copy stays"
    );

    runner.cast(disenchant).target_object(banishment).resolve();
    assert_eq!(named_on_battlefield(runner.state(), P1, "Soldier"), 2);
    assert_eq!(named_on_battlefield(runner.state(), P2, "Soldier"), 1);
    assert_eq!(named_on_battlefield(runner.state(), P0, "Soldier"), 1);
}

/// CR 610.3b + CR 608.2c: a mass-only bounded move (the root `ChangeZoneAll`
/// itself carries "until this creature leaves") refuses on its own latch when
/// the host left first, and its "if you do" rider sees the move as not
/// performed (no draw). Typed fixture: no printed card carries this exact
/// text; it isolates the mass node with no bounded single-target node above it.
#[test]
fn mass_only_until_exile_refuses_and_its_if_you_do_rider_does_not_fire() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Island");
    let host = scenario
        .add_creature_to_hand_from_oracle(P0, "Detention Warden", 2, 2, MASS_UNTIL_HOST)
        .with_mana_cost(free())
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();
    assert_mass_only_fixture_shape(&runner, host);

    stage_etb(&mut runner, host, None);
    remove_host_in_response(&mut runner, P1, murder, host);
    // Reach guard: the mass ROOT node latched the departure itself.
    assert!(
        pending_etb_latches(runner.state(), host)[0],
        "mass root latched"
    );
    let hand_before = hand_size(runner.state(), P0);

    settle(&mut runner);
    assert!(on_battlefield(runner.state(), victim), "nothing moves");
    assert_eq!(links_from(runner.state(), host), 0, "no return links");
    assert_eq!(runner.state().last_effect_count, Some(0), "count 0");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before,
        "the \"if you do\" draw must not happen"
    );
}

/// Control: with the host alive, the same fixture exiles the opponent's
/// creature and the "if you do" draw happens.
#[test]
fn mass_only_until_exile_with_host_alive_moves_and_draws() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Island");
    let host = scenario
        .add_creature_to_hand_from_oracle(P0, "Detention Warden", 2, 2, MASS_UNTIL_HOST)
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();
    assert_mass_only_fixture_shape(&runner, host);

    stage_etb(&mut runner, host, None);
    let hand_before = hand_size(runner.state(), P0);
    settle(&mut runner);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile, "moved");
    assert_eq!(links_from(runner.state(), host), 1, "one return link");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before + 1,
        "drew a card"
    );
}

/// CR 118.12: with the host alive and no creature to exile, the mass exile was
/// still performed ("started"), so its "if you do" draw happens exactly once.
/// Only a CR 610.3b refusal is non-performance.
#[test]
fn mass_only_until_exile_with_nothing_to_exile_still_draws() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Island");
    let host = scenario
        .add_creature_to_hand_from_oracle(P0, "Detention Warden", 2, 2, MASS_UNTIL_HOST)
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();
    assert_mass_only_fixture_shape(&runner, host);

    stage_etb(&mut runner, host, None);
    let hand_before = hand_size(runner.state(), P0);
    settle(&mut runner);
    assert!(on_battlefield(runner.state(), host), "host stays");
    assert!(
        on_battlefield(runner.state(), mine),
        "nothing of mine moves"
    );
    assert_eq!(links_from(runner.state(), host), 0, "nothing exiled");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before + 1,
        "an empty but performed mass exile still satisfies \"if you do\""
    );
}

/// SHAPE guard for the typed fixture: root `ChangeZoneAll` carrying the
/// until-leaves duration, with a conditioned draw rider.
fn assert_mass_only_fixture_shape(runner: &GameRunner, host: ObjectId) {
    let execute = runner.state().objects[&host]
        .base_trigger_definitions
        .iter()
        .find_map(|trigger| trigger.execute.as_deref())
        .expect("ETB execute");
    assert!(
        matches!(
            &*execute.effect,
            Effect::ChangeZoneAll {
                destination: Zone::Exile,
                ..
            }
        ),
        "fixture root must be the mass exile, got {:?}",
        execute.effect
    );
    assert!(execute.duration.is_some(), "fixture root must be bounded");
    let rider = execute.sub_ability.as_deref().expect("if-you-do rider");
    assert!(
        matches!(&*rider.effect, Effect::Draw { .. }),
        "rider is a draw"
    );
    assert!(rider.condition.is_some(), "rider is conditioned");
}

/// CR 608.2h + CR 201.2a + CR 707.2: the exiled target is a real Clone copying
/// Grizzly Bears. Its copied name reverts once it leaves the battlefield, but
/// "the same name as that permanent" is the name it had there, so P1's Bears
/// token (unkicked Rite of Replication) is exiled too.
#[test]
fn legions_to_ashes_uses_the_copied_name_of_an_exiled_clone() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let model = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let clone = scenario
        .add_creature_to_hand_from_oracle(P1, "Clone", 0, 0, CLONE)
        .with_subtypes(vec!["Shapeshifter"])
        .with_mana_cost(free())
        .id();
    let my_token = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let rite = scenario
        .add_spell_to_hand(P1, "Rite of Replication", false)
        .from_oracle_text_with_keywords(&["Kicker"], RITE_OF_REPLICATION)
        .with_mana_cost(free())
        .id();
    let legions = scenario
        .add_spell_to_hand_from_oracle(P0, "Legions to Ashes", false, LEGIONS_TO_ASHES)
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();
    make_token(&mut runner, my_token);

    // P1's main phase for the Clone and Rite casts.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .cast(clone)
        .replacement_choice(0)
        .copy_target(model)
        .resolve();
    assert_eq!(runner.state().objects[&clone].name, "Grizzly Bears");
    assert_eq!(runner.state().objects[&clone].base_name, "Clone");
    runner
        .cast(rite)
        .decline_optional()
        .target_object(model)
        .resolve();
    let p1_token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let o = &runner.state().objects[id];
            o.controller == P1 && o.is_token && o.name == "Grizzly Bears"
        })
        .expect("Rite created one Bears token");

    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.cast(legions).target_object(clone).resolve();

    assert_eq!(
        runner.state().objects[&clone].zone,
        Zone::Exile,
        "target exiled"
    );
    assert!(
        !on_battlefield(runner.state(), p1_token),
        "P1's same-name (copied-name) token must be exiled"
    );
    assert!(
        on_battlefield(runner.state(), model),
        "nontoken Bears stays"
    );
    assert!(
        on_battlefield(runner.state(), my_token),
        "the caster's token stays"
    );
}

/// Control (CR 608.2b): the target is bounced in response, so the spell's only
/// target is illegal and nothing else happens either.
#[test]
fn legions_to_ashes_with_bounced_target_does_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin_token = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Legions to Ashes", false, LEGIONS_TO_ASHES)
        .with_mana_cost(free())
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Unsummon",
            true,
            "Return target creature to its owner's hand.",
        )
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();
    make_token(&mut runner, twin_token);

    let _ = runner.cast(spell).target_object(target).commit();
    let _ = runner.cast(unsummon).target_object(target).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&target].zone, Zone::Hand, "bounced");
    settle(&mut runner);
    assert!(on_battlefield(runner.state(), twin_token), "no mass exile");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// Control (CR 608.2c + CR 608.2h): the target is owned by P2 but controlled
/// by P1, so "that player" is P1 — only P1's same-name tokens are exiled.
#[test]
fn legions_to_ashes_binds_the_targets_controller_not_its_owner() {
    let mut scenario = GameScenario::new_n_player(3, 71);
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario
        .add_creature(P2, "Soldier", 1, 1)
        .controlled_by(P1)
        .id();
    let p1_token = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let p2_token = scenario.add_creature(P2, "Soldier", 1, 1).id();
    let my_token = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Legions to Ashes", false, LEGIONS_TO_ASHES)
        .with_mana_cost(free())
        .id();
    let mut runner = scenario.build();
    for token in [p1_token, p2_token, my_token] {
        make_token(&mut runner, token);
    }
    assert_eq!(runner.state().objects[&target].controller, P1);

    runner.cast(spell).target_object(target).resolve();
    assert_eq!(runner.state().objects[&target].zone, Zone::Exile);
    assert!(
        !on_battlefield(runner.state(), p1_token),
        "the controller's token"
    );
    assert!(
        on_battlefield(runner.state(), p2_token),
        "not the owner's token"
    );
    assert!(
        on_battlefield(runner.state(), my_token),
        "not the caster's token"
    );
}

// --- Round 3: CR 118.12 ("if you do") vs CR 603.12 ("when you do") ---------

/// Like `settle`, but answers every "you may" prompt with accept. Returns how
/// many prompts were answered.
fn settle_accepting(runner: &mut GameRunner) -> usize {
    let mut accepted = 0;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional");
                accepted += 1;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return accepted,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("resolution halted at {other:?}"),
        }
    }
    panic!("resolution bound exceeded");
}

fn etb_execute(runner: &GameRunner, host: ObjectId) -> &AbilityDefinition {
    runner.state().objects[&host]
        .base_trigger_definitions
        .iter()
        .find_map(|trigger| trigger.execute.as_deref())
        .expect("ETB execute")
}

/// SHAPE guard: a bounded root `ChangeZoneAll` exile with the given optionality,
/// followed by a Draw rider gated by `rider`.
fn assert_bounded_mass_root(
    runner: &GameRunner,
    host: ObjectId,
    optional: bool,
    rider: AbilityCondition,
) {
    let execute = etb_execute(runner, host);
    assert!(
        matches!(
            &*execute.effect,
            Effect::ChangeZoneAll {
                destination: Zone::Exile,
                ..
            }
        ),
        "fixture root must be the mass exile, got {:?}",
        execute.effect
    );
    assert!(execute.duration.is_some(), "fixture root must be bounded");
    assert_eq!(execute.optional, optional, "fixture root optionality");
    let draw = execute.sub_ability.as_deref().expect("rider");
    assert!(
        matches!(&*draw.effect, Effect::Draw { .. }),
        "rider is a draw"
    );
    assert_eq!(draw.condition, Some(rider), "rider gate");
}

fn if_you_do() -> AbilityCondition {
    AbilityCondition::EffectOutcome {
        signal: EffectOutcomeSignal::OptionalEffectPerformed,
    }
}

/// Mass-host board: P0's host in hand, `victims` opposing creatures, a stocked
/// library, and P1's Murder.
fn mass_host_board(
    oracle: &str,
    victims: usize,
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victims: Vec<ObjectId> = (0..victims)
        .map(|_| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
        .collect();
    scenario.add_card_to_library_top(P0, "Island");
    scenario.add_card_to_library_top(P0, "Island");
    let host = scenario
        .add_creature_to_hand_from_oracle(P0, "Detention Warden", 2, 2, oracle)
        .with_mana_cost(free())
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
        .with_mana_cost(free())
        .id();
    (scenario.build(), host, victims, murder)
}

/// CR 610.3b + CR 118.12, Z2: a refused bounded mass exile is scoped to its
/// own node. A later, independent resolution — Dark Depths' "sacrifice it. If
/// you do, create Marit Lage" — must still see its own sacrifice as performed.
#[test]
fn refused_deputy_does_not_stop_a_later_dark_depths_marit_lage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let twin = scenario.add_creature(P1, "Soldier", 1, 1).id();
    let deputy = scenario
        .add_creature_to_hand_from_oracle(P0, "Deputy of Detention", 1, 3, DEPUTY_OF_DETENTION)
        .with_mana_cost(free())
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, "Destroy target creature.")
        .with_mana_cost(free())
        .id();
    let depths = scenario
        .add_land_from_oracle(P0, "Dark Depths", DARK_DEPTHS)
        .as_legendary()
        .id();
    scenario.with_counter(depths, CounterType::Generic("ice".to_string()), 1);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    stage_etb(&mut runner, deputy, Some(target));
    remove_host_in_response(&mut runner, P1, murder, deputy);
    assert_eq!(
        pending_etb_latches(runner.state(), deputy),
        vec![true, true]
    );
    settle(&mut runner);
    assert!(on_battlefield(runner.state(), target) && on_battlefield(runner.state(), twin));

    give_priority(&mut runner, P0);
    let activation = runner.state().objects[&depths]
        .abilities
        .iter()
        .position(|a| matches!(&*a.effect, Effect::RemoveCounter { .. }))
        .expect("Dark Depths' remove-counter ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: depths,
            ability_index: activation,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Dark Depths");
    settle(&mut runner);

    // Reach guard: the state trigger resolved and sacrificed Dark Depths.
    assert_eq!(runner.state().objects[&depths].zone, Zone::Graveyard);
    let marit_lage = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| runner.state().objects[*id].name == "Marit Lage")
        .count();
    assert_eq!(
        marit_lage, 1,
        "the sacrifice was performed, so Marit Lage is created"
    );
}

/// CR 603.12 + CR 610.3b: a refused mass exile moved nothing, so its "when you
/// do" reflexive never triggers.
#[test]
fn mass_when_you_do_refused_does_not_reflex() {
    let (mut runner, host, victims, murder) = mass_host_board(MASS_WHEN_YOU_DO, 1);
    assert_bounded_mass_root(&runner, host, false, AbilityCondition::WhenYouDo);
    stage_etb(&mut runner, host, None);
    remove_host_in_response(&mut runner, P1, murder, host);
    assert!(
        pending_etb_latches(runner.state(), host)[0],
        "mass root latched"
    );
    let hand_before = hand_size(runner.state(), P0);
    settle(&mut runner);
    assert!(on_battlefield(runner.state(), victims[0]), "nothing moves");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before,
        "no reflexive draw"
    );
}

/// CR 603.12: with nothing to exile, no exile event occurred, so no reflexive —
/// unlike "if you do" (CR 118.12), which an empty but started move satisfies.
#[test]
fn mass_when_you_do_with_nothing_to_exile_does_not_reflex() {
    let (mut runner, host, _, _) = mass_host_board(MASS_WHEN_YOU_DO, 0);
    assert_bounded_mass_root(&runner, host, false, AbilityCondition::WhenYouDo);
    stage_etb(&mut runner, host, None);
    let hand_before = hand_size(runner.state(), P0);
    settle(&mut runner);
    assert!(on_battlefield(runner.state(), host), "host stays");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before,
        "no reflexive draw"
    );
}

/// Control (CR 603.12): one creature exiled, so the reflexive draws once.
#[test]
fn mass_when_you_do_with_a_victim_reflexes_once() {
    let (mut runner, host, victims, _) = mass_host_board(MASS_WHEN_YOU_DO, 1);
    assert_bounded_mass_root(&runner, host, false, AbilityCondition::WhenYouDo);
    stage_etb(&mut runner, host, None);
    let hand_before = hand_size(runner.state(), P0);
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&victims[0]].zone,
        Zone::Exile,
        "moved"
    );
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before + 1,
        "one reflexive draw"
    );
}

/// CR 610.3b + CR 118.12: an ACCEPTED "you may" mass exile whose host already
/// left is refused; the accept mark must not count as performance.
#[test]
fn accepted_optional_mass_exile_refused_does_not_satisfy_if_you_do() {
    let (mut runner, host, victims, murder) = mass_host_board(OPTIONAL_MASS_IF_YOU_DO, 1);
    assert_bounded_mass_root(&runner, host, true, if_you_do());
    stage_etb(&mut runner, host, None);
    remove_host_in_response(&mut runner, P1, murder, host);
    assert!(
        pending_etb_latches(runner.state(), host)[0],
        "mass root latched"
    );
    let hand_before = hand_size(runner.state(), P0);
    settle_accepting(&mut runner);
    assert!(on_battlefield(runner.state(), victims[0]), "nothing moves");
    assert_eq!(links_from(runner.state(), host), 0, "no return links");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before,
        "no \"if you do\" draw"
    );
}

/// CR 118.12: an accepted, possible, but empty "you may" mass exile was
/// performed, so "if you do" draws exactly once.
#[test]
fn accepted_optional_mass_exile_with_nothing_to_exile_satisfies_if_you_do() {
    let (mut runner, host, _, _) = mass_host_board(OPTIONAL_MASS_IF_YOU_DO, 0);
    assert_bounded_mass_root(&runner, host, true, if_you_do());
    stage_etb(&mut runner, host, None);
    let hand_before = hand_size(runner.state(), P0);
    let accepted = settle_accepting(&mut runner);
    assert!(
        accepted >= 1,
        "reach: the \"you may\" was offered and accepted"
    );
    assert_eq!(hand_size(runner.state(), P0), hand_before + 1, "one draw");
}

/// CR 603.12: the same accepted, empty move witnessed no exile event, so its
/// "when you do" reflexive does not trigger despite the accept mark.
#[test]
fn accepted_optional_mass_exile_with_nothing_to_exile_does_not_reflex() {
    let (mut runner, host, _, _) = mass_host_board(OPTIONAL_MASS_WHEN_YOU_DO, 0);
    assert_bounded_mass_root(&runner, host, true, AbilityCondition::WhenYouDo);
    stage_etb(&mut runner, host, None);
    let hand_before = hand_size(runner.state(), P0);
    let accepted = settle_accepting(&mut runner);
    assert!(
        accepted >= 1,
        "reach: the \"you may\" was offered and accepted"
    );
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before,
        "no reflexive draw"
    );
}

/// CR 610.3b + CR 118.12: the bounded mass exile is the "if you do" child of an
/// accepted optional draw, so it arrives already marked performed. Its own
/// refusal still keeps its own "if you do" draw from happening.
#[test]
fn refused_mass_exile_with_inherited_performed_mark_does_not_satisfy_if_you_do() {
    let (mut runner, host, victims, murder) = mass_host_board(INHERITED_MASS_IF_YOU_DO, 1);
    let execute = etb_execute(&runner, host);
    assert!(matches!(&*execute.effect, Effect::Draw { .. }) && execute.optional);
    let mass = execute.sub_ability.as_deref().expect("mass node");
    assert!(matches!(
        &*mass.effect,
        Effect::ChangeZoneAll {
            destination: Zone::Exile,
            ..
        }
    ));
    assert!(mass.duration.is_some() && mass.condition == Some(if_you_do()));
    let rider = mass.sub_ability.as_deref().expect("final draw");
    assert_eq!(rider.condition, Some(if_you_do()));

    stage_etb(&mut runner, host, None);
    remove_host_in_response(&mut runner, P1, murder, host);
    assert!(
        pending_etb_latches(runner.state(), host)[1],
        "mass node latched"
    );
    let hand_before = hand_size(runner.state(), P0);
    let accepted = settle_accepting(&mut runner);
    assert!(accepted >= 1, "reach: the optional draw was accepted");
    assert!(on_battlefield(runner.state(), victims[0]), "nothing moves");
    assert_eq!(
        hand_size(runner.state(), P0),
        hand_before + 1,
        "only the accepted first draw; the refused exile's \"if you do\" draw must not happen"
    );
}

/// CR 610.3b timing: the mass exile includes its own source, so the "until"
/// event happens DURING this move, not before it. The move is performed and
/// "if you do" draws once; only events before the node's own window refuse it.
/// Activated (not an ETB) so the returning source does not trigger again.
#[test]
fn mass_exile_that_exiles_its_own_source_still_satisfies_if_you_do() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Island");
    scenario.add_card_to_library_top(P0, "Island");
    let host = scenario
        .add_creature_from_oracle(P0, "Detention Warden", 2, 2, SELF_EXILING_MASS_IF_YOU_DO)
        .id();
    let mut runner = scenario.build();
    let ability = &runner.state().objects[&host].base_abilities[0];
    assert!(
        matches!(
            &*ability.effect,
            Effect::ChangeZoneAll {
                destination: Zone::Exile,
                ..
            }
        ),
        "fixture: mass exile, got {:?}",
        ability.effect
    );
    assert!(ability.duration.is_some(), "fixture: bounded");
    let rider = ability.sub_ability.as_deref().expect("rider");
    assert!(matches!(&*rider.effect, Effect::Draw { .. }));
    assert_eq!(rider.condition, Some(if_you_do()));

    let victim_incarnation = runner.state().objects[&victim].incarnation;
    let host_incarnation = runner.state().objects[&host].incarnation;
    let hand_before = hand_size(runner.state(), P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: host,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate");
    settle(&mut runner);
    // Reach guard (CR 400.7): the source and the victim changed zones (new
    // incarnations), whether or not the source's departure already returned them.
    assert_ne!(
        runner.state().objects[&host].incarnation,
        host_incarnation,
        "source moved"
    );
    assert_ne!(
        runner.state().objects[&victim].incarnation,
        victim_incarnation,
        "victim moved"
    );
    assert_eq!(hand_size(runner.state(), P0), hand_before + 1, "one draw");
}

/// CR 201.2 + CR 115.1: Detention Sphere's ETB target is "a nonland permanent
/// not named Detention Sphere" — another Detention Sphere is not a legal
/// target. CR 201.2a: the mass conjunct exiles every other permanent with the
/// target's name regardless of controller, and CR 607.2a: the
/// leaves-the-battlefield trigger returns all of them, not just the target.
#[test]
fn detention_sphere_exiles_same_named_permanents_and_returns_them_all() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let twin = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mine = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let other_name = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let rival_sphere = scenario
        .add_enchantment_from_oracle(P1, "Detention Sphere", DETENTION_SPHERE)
        .id();

    let sphere = scenario
        .add_spell_to_hand(P0, "Detention Sphere", false)
        .as_enchantment()
        .from_oracle_text(DETENTION_SPHERE)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::White, ManaCostShard::Blue],
        })
        .id();
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .with_mana_cost(free())
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::White, ManaType::Blue, ManaType::Colorless]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );

    let mut runner = scenario.build();
    let victim_incarnation = runner.state().objects[&victim].incarnation;
    let twin_incarnation = runner.state().objects[&twin].incarnation;
    let mine_incarnation = runner.state().objects[&mine].incarnation;
    let _ = runner.cast(sphere).commit();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "Detention Sphere's {{1}}{{W}}{{U}} must be paid"
    );

    let mut legal_targets = None;
    let mut accepted = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                legal_targets = Some(target_slots[0].legal_targets.clone());
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(victim)),
                    })
                    .expect("choose the ETB target");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                accepted = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the exile");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("resolution halted at {other:?}"),
        }
    }
    assert!(on_battlefield(runner.state(), sphere), "the Sphere entered");
    assert!(accepted, "the \"you may\" exile must be offered");

    // CR 201.2: the name restriction removes the other Sphere from the target
    // set while the rest of the nonland permanents stay legal.
    let legal_targets = legal_targets.expect("the ETB must prompt for its target");
    assert!(
        legal_targets.contains(&TargetRef::Object(victim))
            && legal_targets.contains(&TargetRef::Object(other_name)),
        "nonland permanents not named Detention Sphere are legal: {legal_targets:?}"
    );
    assert!(
        !legal_targets.contains(&TargetRef::Object(rival_sphere)),
        "a permanent named Detention Sphere must not be a legal target: {legal_targets:?}"
    );

    // CR 201.2a: every permanent named Grizzly Bears is exiled, including the
    // Sphere controller's own; a differently named permanent stays.
    let state = runner.state();
    for (id, label) in [
        (victim, "target"),
        (twin, "opponent's twin"),
        (mine, "own twin"),
    ] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Exile,
            "{label} must be exiled"
        );
    }
    assert!(on_battlefield(state, other_name), "Runeclaw Bear must stay");
    assert!(
        on_battlefield(state, rival_sphere),
        "the other Sphere must stay"
    );

    // CR 607.2a: the leaves-the-battlefield trigger returns every
    // card the enters trigger exiled, under each owner's control.
    let _ = runner.cast(disenchant).target_object(sphere).commit();
    settle(&mut runner);
    assert_eq!(runner.state().objects[&sphere].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(named_on_battlefield(runner.state(), P1, "Grizzly Bears"), 2);
    assert_eq!(named_on_battlefield(runner.state(), P0, "Grizzly Bears"), 1);
    assert!(
        on_battlefield(runner.state(), victim),
        "victim returned to battlefield"
    );
    assert!(
        on_battlefield(runner.state(), twin),
        "twin returned to battlefield"
    );
    assert!(
        on_battlefield(runner.state(), mine),
        "mine returned to battlefield"
    );
    assert_ne!(
        runner.state().objects[&victim].incarnation,
        victim_incarnation,
        "victim returned as new object"
    );
    assert_ne!(
        runner.state().objects[&twin].incarnation,
        twin_incarnation,
        "twin returned as new object"
    );
    assert_ne!(
        runner.state().objects[&mine].incarnation,
        mine_incarnation,
        "mine returned as new object"
    );
}

/// CR 603.2c + CR 603.10a: When Detention Sphere exiles a Dour Port-Mage and another
/// Dour Port-Mage with the same name, both creatures leave the battlefield in the
/// same logical zone-change group. Each Port-Mage looks back in time and sees the
/// other leave, so their controller draws two cards (one per Port-Mage).
#[test]
fn detention_sphere_co_departure_draws_two_cards_for_two_dour_port_mages() {
    const DOUR: &str =
        "Whenever one or more other creatures you control leave the battlefield without dying, draw a card.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let mage1 = scenario
        .add_creature_from_oracle(P1, "Dour Port-Mage", 1, 3, DOUR)
        .id();
    let mage2 = scenario
        .add_creature_from_oracle(P1, "Dour Port-Mage", 1, 3, DOUR)
        .id();
    scenario.add_card_to_library_top(P1, "Island");
    scenario.add_card_to_library_top(P1, "Island");

    let sphere = scenario
        .add_spell_to_hand(P0, "Detention Sphere", false)
        .as_enchantment()
        .from_oracle_text(DETENTION_SPHERE)
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    let p1_hand_before = hand_size(runner.state(), P1);

    let _ = runner.cast(sphere).commit();

    let mut accepted = false;
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(mage1)),
                    })
                    .expect("choose target mage");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                accepted = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the exile");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("resolution halted at {other:?}"),
        }
    }

    assert!(accepted, "exile choice must be offered");
    assert_eq!(
        runner.state().objects[&mage1].zone,
        Zone::Exile,
        "target Mage exiled"
    );
    assert_eq!(
        runner.state().objects[&mage2].zone,
        Zone::Exile,
        "same-name Mage exiled"
    );
    // CR 603.10a: Both Mages leave in one simultaneous event. Each sees the other
    // leave, so P1 draws 2 cards (one per Mage).
    assert_eq!(
        hand_size(runner.state(), P1),
        p1_hand_before + 2,
        "both Port-Mages observe the co-departure and trigger"
    );
}

/// CR 603.2c: Detention Sphere's targeted exile and same-name mass exile form a
/// single logical zone-change group. Triggers observing cards put into exile from
/// the battlefield (Ketramose: "Whenever one or more cards are put into exile...")
/// trigger only once each time the event occurs.
#[test]
fn detention_sphere_triggers_ketramose_only_once_for_mass_exile() {
    const KETRAMOSE: &str =
        "Whenever one or more cards are put into exile from graveyards and/or the battlefield during your turn, you draw a card and lose 1 life.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _ketramose = scenario
        .add_creature_from_oracle(P0, "Ketramose", 3, 3, KETRAMOSE)
        .id();
    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let twin = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_card_to_library_top(P0, "Island");
    scenario.add_card_to_library_top(P0, "Island");

    let sphere = scenario
        .add_spell_to_hand(P0, "Detention Sphere", false)
        .as_enchantment()
        .from_oracle_text(DETENTION_SPHERE)
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    let _ = runner.cast(sphere).commit();
    let p0_hand_before = hand_size(runner.state(), P0);
    let p0_life_before = runner.state().players[P0.0 as usize].life;

    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(victim)),
                    })
                    .expect("choose target");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept exile");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("resolution halted at {other:?}"),
        }
    }

    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&twin].zone, Zone::Exile);
    // Ketramose triggers ONCE, so P0 draws 1 card and loses 1 life.
    assert_eq!(
        hand_size(runner.state(), P0),
        p0_hand_before + 1,
        "Ketramose must trigger exactly once for the single exile event"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        p0_life_before - 1,
        "Ketramose life loss must happen exactly once"
    );
}

/// CR 113.7a + CR 201.2 + CR 707.2a: An ability on the stack exists independently of its source.
/// Detention Sphere's mass clause ("and all other permanents with the same name as
/// that permanent") excludes the target permanent (`DistinctFrom(ParentTarget)`),
/// not the source. If Detention Sphere becomes a copy of the target creature while its ETB
/// trigger is on the stack (via Mirrorform), it shares the target's name and is exiled
/// by the mass clause. Because the copy effect replaced its rules text, it has no LTB
/// trigger, and both cards remain in exile.
#[test]
fn detention_sphere_exiles_renamed_source_if_it_matches_target_name() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let victim = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bystander = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();

    let sphere = scenario
        .add_spell_to_hand(P0, "Detention Sphere", false)
        .as_enchantment()
        .from_oracle_text(DETENTION_SPHERE)
        .with_mana_cost(free())
        .id();

    const MIRRORFORM: &str =
        "Each nonland permanent you control becomes a copy of target non-Aura permanent.";
    let mirrorform = scenario
        .add_spell_to_hand_from_oracle(P0, "Mirrorform", true, MIRRORFORM)
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    let victim_incarnation = runner.state().objects[&victim].incarnation;
    let bystander_incarnation = runner.state().objects[&bystander].incarnation;
    let _ = runner.cast(sphere).commit();

    // Drive until target is selected and trigger is on stack
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(victim)),
                    })
                    .expect("choose target");
                break;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("unexpected wait: {other:?}"),
        }
    }

    let sphere_incarnation = runner.state().objects[&sphere].incarnation;

    // Now Detention Sphere is on the battlefield and its ETB trigger is on the stack.
    // Cast Mirrorform in response, targeting Grizzly Bears (the victim).
    let _ = runner.cast(mirrorform).target_object(victim).commit();

    // Resolve Mirrorform first, then resolve the ETB trigger
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept exile");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("resolution halted at {other:?}"),
        }
    }

    // CR 113.7a + CR 201.2 + CR 707.2a: Both victim and the copied Sphere were exiled together.
    // Because Mirrorform made the Sphere a copy of Grizzly Bears, it lost its leaves-the-battlefield
    // ability, so neither card returns. Both remain in exile.
    assert_ne!(
        runner.state().objects[&victim].incarnation,
        victim_incarnation,
        "target Grizzly Bears changed incarnation (moved to exile)"
    );
    assert_ne!(
        runner.state().objects[&sphere].incarnation,
        sphere_incarnation,
        "copied Sphere changed incarnation (moved to exile)"
    );
    assert_eq!(
        runner.state().objects[&victim].zone,
        Zone::Exile,
        "victim must remain in exile"
    );
    assert_eq!(
        runner.state().objects[&sphere].zone,
        Zone::Exile,
        "copied Sphere must remain in exile"
    );
    assert_eq!(
        runner.state().objects[&bystander].incarnation,
        bystander_incarnation,
        "bystander was never touched"
    );
    assert!(
        on_battlefield(runner.state(), bystander),
        "bystander stays on the battlefield"
    );
    assert!(runner.state().stack.is_empty());
}

/// CR 603.10a + CR 608.2c: Eradicate's search is a separate later instruction from its
/// initial targeted exile, not a coordinated same-name conjunct. Multi-zone sweeps do not
/// coalesce into the first exile event.
/// When Eradicate targets Quintorius, Field Historian while another copy is in the graveyard,
/// the battlefield Quintorius is already in exile when the graveyard copy leaves, so its
/// lookback graveyard-leave trigger does not see the graveyard departure and produces no Spirit.
/// Eradicate's trailing instruction then shuffles the library.
#[test]
fn eradicate_does_not_coalesce_with_graveyard_search_and_triggers_no_quintorius_spirit() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let quin_bf = scenario
        .add_creature_from_oracle(P1, "Quintorius, Field Historian", 2, 4, QUINTORIUS)
        .id();
    let quin_gy = scenario
        .add_creature_to_graveyard(P1, "Quintorius, Field Historian", 2, 4)
        .from_oracle_text(QUINTORIUS)
        .id();

    let eradicate = scenario
        .add_spell_to_hand_from_oracle(P0, "Eradicate", false, ERADICATE)
        .with_mana_cost(free())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(eradicate).target_objects(&[quin_bf]).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Eradicate must resolve cleanly, got {:?}",
        outcome.final_waiting_for()
    );

    outcome.assert_zone(&[quin_bf, quin_gy], Zone::Exile);
    assert!(
        !runner.state().battlefield.iter().any(|id| {
            let object = &runner.state().objects[id];
            object.card_types.subtypes.iter().any(|s| s == "Spirit")
        }),
        "CR 603.10a: battlefield Quintorius is already in exile when graveyard copy leaves, so no Spirit triggers"
    );
    let shuffled = outcome.events().iter().any(|e| {
        matches!(
            e,
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } if *player_id == P1
        )
    });
    assert!(
        shuffled,
        "Eradicate's trailing instruction must shuffle target player's library"
    );
}
