//! CR 118.1 + CR 608.2h: an optional resolution payment of a printed mana cost
//! "for each" counted object. Overencumbered: "that player may pay {1} for each
//! artifact they control." Rogue Skycaptain: "You may pay {2} for each wage
//! counter on it."

use engine::ai_support::legal_actions_full;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AutoMayChoice, GameState, ManaChoice, MayTriggerAutoChoiceScope, PayCostKind, PayableResource,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const OVERENCUMBERED: &str = "Enchant opponent\n\
When this Aura enters, enchanted opponent creates a Clue token, a Food token, and a Junk token.\n\
At the beginning of combat on enchanted opponent's turn, that player may pay {1} for each artifact they control. If they don't, creatures can't attack this combat.";
const ROGUE_SKYCAPTAIN: &str = "Flying\n\
At the beginning of your upkeep, put a wage counter on this creature. You may pay {2} for each wage counter on it. If you don't, remove all wage counters from this creature and an opponent gains control of it.";
const LOTUS_PETAL: &str = "{T}, Sacrifice this artifact: Add one mana of any color.";
const KRARK_CLAN_IRONWORKS: &str = "Sacrifice an artifact: Add {C}{C}.";
const ELVISH_SPIRIT_GUIDE: &str = "Exile this card from your hand: Add {G}.";
const BOROS_SIGNET: &str = "{1}, {T}: Add {R}{W}.";
const BOTTOMLESS_VAULT: &str = "This land enters tapped.\n\
You may choose not to untap this land during your untap step.\n\
At the beginning of your upkeep, if this land is tapped, put a storage counter on it.\n\
{T}, Remove any number of storage counters from this land: Add {B} for each storage counter removed this way.";
const CRYSTAL_VEIN: &str = "{T}: Add {C}.\n{T}, Sacrifice this land: Add {C}{C}.";
const HORN_OF_RAMOS: &str = "{T}: Add {G}.\nSacrifice this artifact: Add {G}.";
const DOUBLING_CUBE: &str = "{3}, {T}: Double the amount of each type of unspent mana you have.";
const SHATTERSTORM: &str = "Destroy all artifacts. They can't be regenerated.";

/// P0's turn with Overencumbered in hand and a Lotus Petal on P0's side, which
/// is never among the artifacts P1 pays for; P1 has a creature and `lands` lands.
struct Setup {
    scenario: GameScenario,
    aura: ObjectId,
    creature: ObjectId,
    lands: Vec<ObjectId>,
}

fn overencumbered(lands: usize) -> Setup {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let aura = scenario
        .add_creature_to_hand(P0, "Overencumbered", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::zero())
        .from_oracle_text_with_keywords(&["Enchant opponent"], OVERENCUMBERED)
        .id();
    scenario.add_artifact_from_oracle(P0, "Lotus Petal", LOTUS_PETAL);
    let creature = scenario.add_vanilla(P1, 2, 2);
    let lands = add_plains(&mut scenario, P1, lands);
    scenario.with_library_top(P1, &["Plains", "Plains"]);
    Setup {
        scenario,
        aura,
        creature,
        lands,
    }
}

fn add_plains(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| scenario.add_basic_land(player, ManaColor::White))
        .collect()
}

/// P0 enchants P1, whose three tokens then enter.
fn enchant_opponent(scenario: GameScenario, aura: ObjectId) -> GameRunner {
    let mut runner = scenario.build();
    runner.cast(aura).target_player(P1).resolve();
    runner.advance_until_stack_empty();
    for name in ["Clue Token", "Food Token", "Junk Token"] {
        token(&runner, name);
    }
    runner
}

fn token(runner: &GameRunner, name: &str) -> ObjectId {
    let mut objects = runner.state().objects.values();
    objects
        .find(|object| object.name == name && object.controller == P1)
        .unwrap_or_else(|| panic!("P1 controls no {name}"))
        .id
}

/// Pass priority until `stop`; any other prompt on the way is unexpected.
fn pass_until(runner: &mut GameRunner, stop: impl Fn(&GameState) -> bool) {
    for _ in 0..64 {
        if stop(runner.state()) {
            return;
        }
        let waiting = &runner.state().waiting_for;
        assert!(
            matches!(waiting, WaitingFor::Priority { .. }),
            "unexpected prompt: {waiting:?}"
        );
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("the awaited state never came");
}

/// Advance to `source`'s trigger on the stack in `player`'s `phase`.
fn to_trigger(runner: &mut GameRunner, source: ObjectId, player: PlayerId, phase: Phase) {
    pass_until(runner, |state| {
        state.active_player == player
            && state.phase == phase
            && state.stack.iter().any(|entry| entry.source_id == source)
    });
}

/// Resolve the trigger into its offer and assert who is asked, and when.
fn to_offer(runner: &mut GameRunner, source: ObjectId, payer: PlayerId, phase: Phase) {
    pass_until(runner, |state| {
        state.stack.is_empty() || !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    assert_offer(runner, source, payer, phase);
}

fn assert_offer(runner: &GameRunner, source: ObjectId, payer: PlayerId, phase: Phase) {
    let state = runner.state();
    match state.waiting_for {
        WaitingFor::OptionalEffectChoice {
            player, source_id, ..
        } => assert_eq!((player, source_id), (payer, source)),
        ref other => panic!("expected the payment offer, got {other:?}"),
    }
    assert_eq!((state.active_player, state.phase), (payer, phase));
}

/// Answer the offer; the trigger then finishes in the same step.
fn answer(runner: &mut GameRunner, accept: bool) {
    let (payer, phase) = (runner.state().active_player, runner.state().phase);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer the payment offer");
    assert_priority(runner, payer, phase);
}

/// Nothing is on the stack and `player` has priority in their own `phase`.
fn assert_priority(runner: &GameRunner, player: PlayerId, phase: Phase) {
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player });
    assert_eq!((state.active_player, state.phase), (player, phase));
    assert!(state.stack.is_empty());
}

/// `player` activates `ironworks` at an offer and sacrifices `artifact`.
fn sacrifice_for_mana(
    runner: &mut GameRunner,
    player: PlayerId,
    ironworks: ObjectId,
    artifact: ObjectId,
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: ironworks,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate Krark-Clan Ironworks at the offer");
    match &runner.state().waiting_for {
        WaitingFor::PayCost {
            player: chooser,
            kind: PayCostKind::Sacrifice,
            choices,
            ..
        } => {
            assert_eq!(*chooser, player);
            assert!(choices.contains(&artifact));
        }
        other => panic!("expected the artifact to sacrifice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![artifact],
        })
        .expect("sacrifice the artifact");
    assert!(!runner.state().battlefield.contains(&artifact));
}

/// Activate a mana ability of `source` at an offer.
fn make_mana(runner: &mut GameRunner, source: ObjectId, ability_index: usize) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: Default::default(),
        })
        .expect("activate the mana ability at the offer");
}

fn pool(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

fn tapped(runner: &GameRunner, lands: &[ObjectId]) -> usize {
    lands
        .iter()
        .filter(|land| runner.state().objects[land].tapped)
        .count()
}

/// Leave P1's beginning of combat step and return the creatures P1 may attack with.
fn legal_attackers(runner: &mut GameRunner) -> Vec<ObjectId> {
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    pass_until(runner, |state| state.phase != Phase::BeginCombat);
    let state = runner.state();
    assert_eq!(state.active_player, P1);
    match &state.waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            ..
        } => {
            assert_eq!((*player, state.phase), (P1, Phase::DeclareAttackers));
            valid_attacker_ids.clone()
        }
        WaitingFor::Priority { player } => {
            assert_eq!((*player, state.phase), (P1, Phase::EndCombat));
            Vec::new()
        }
        other => panic!("expected attackers or the end of combat, got {other:?}"),
    }
}

/// CR 118.1: P1 controls three artifacts and pays {3}; P0's artifact isn't
/// counted. The payment made, P1's creature attacks.
#[test]
fn overencumbered_payer_pays_for_each_artifact_they_control() {
    let Setup {
        scenario,
        aura,
        creature,
        lands,
    } = overencumbered(4);
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);
    assert_eq!(tapped(&runner, &lands), 0);

    answer(&mut runner, true);
    assert_eq!(tapped(&runner, &lands), 3);
    assert_eq!(legal_attackers(&mut runner), vec![creature]);
    runner
        .declare_attackers(&[(creature, AttackTarget::Player(P0))])
        .expect("the creature attacks");
    assert!(runner.state().objects[&creature].tapped);
}

/// CR 118.3 + CR 608.2d: with two lands P1 can't pay {3}, so P1 isn't asked,
/// pays nothing, and creatures can't attack. P0's Krark-Clan Ironworks makes no
/// mana for P1.
#[test]
fn overencumbered_unaffordable_payment_is_not_offered() {
    let Setup {
        mut scenario,
        aura,
        lands,
        ..
    } = overencumbered(2);
    scenario.add_artifact_from_oracle(P0, "Krark-Clan Ironworks", KRARK_CLAN_IRONWORKS);
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);

    // `pass_until` rejects every prompt but priority on the way out of the step.
    assert_eq!(legal_attackers(&mut runner), vec![]);
    assert_eq!(tapped(&runner, &lands), 0);
}

/// CR 118.12: "If they don't, creatures can't attack this combat."
#[test]
fn overencumbered_declined_payment_stops_attacks() {
    let Setup {
        scenario,
        aura,
        lands,
        ..
    } = overencumbered(4);
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);

    answer(&mut runner, false);
    assert_eq!(tapped(&runner, &lands), 0);
    assert_eq!(legal_attackers(&mut runner), vec![]);
}

/// CR 118.5: with no artifacts the cost is {0}, which P1 still has to
/// acknowledge and can without any mana.
#[test]
fn overencumbered_zero_artifacts_still_asks_for_zero() {
    let Setup {
        mut scenario,
        aura,
        creature,
        ..
    } = overencumbered(0);
    let shatterstorm = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatterstorm", false, SHATTERSTORM)
        .id();
    let mut runner = enchant_opponent(scenario, aura);
    runner.cast(shatterstorm).resolve();
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);

    answer(&mut runner, true);
    assert_eq!(legal_attackers(&mut runner), vec![creature]);
}

/// CR 608.2g + CR 608.2h: P1 may sacrifice Lotus Petal for mana before paying,
/// but the artifacts were counted when the payment was offered: the cost stays
/// {4}, the Petal's mana and all three lands.
#[test]
fn overencumbered_cost_is_counted_once_when_offered() {
    let Setup {
        mut scenario,
        aura,
        creature,
        lands,
    } = overencumbered(3);
    let petal = scenario
        .add_artifact_from_oracle(P1, "Lotus Petal", LOTUS_PETAL)
        .id();
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);

    runner
        .act(GameAction::ActivateAbility {
            source_id: petal,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate Lotus Petal at the offer");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { player: P1, .. }
    ));
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("choose the mana's color");
    assert_offer(&runner, aura, P1, Phase::BeginCombat);
    assert_eq!(runner.state().objects[&petal].zone, Zone::Graveyard);
    assert_eq!(pool(&runner, P1), 1);

    answer(&mut runner, true);
    assert_eq!((tapped(&runner, &lands), pool(&runner, P1)), (3, 0));
    assert_eq!(legal_attackers(&mut runner), vec![creature]);
}

/// CR 608.2g + CR 608.2h: one land can't pay {4}, but P1 may sacrifice two of
/// the four artifacts to Krark-Clan Ironworks first. The mana pays all of the
/// {4} counted at the offer, so the land stays untapped.
#[test]
fn overencumbered_payer_makes_the_mana_with_ironworks() {
    let Setup {
        mut scenario,
        aura,
        creature,
        lands,
    } = overencumbered(1);
    let ironworks = scenario
        .add_artifact_from_oracle(P1, "Krark-Clan Ironworks", KRARK_CLAN_IRONWORKS)
        .id();
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);

    for name in ["Clue Token", "Food Token"] {
        let artifact = token(&runner, name);
        sacrifice_for_mana(&mut runner, P1, ironworks, artifact);
        assert_offer(&runner, aura, P1, Phase::BeginCombat);
    }
    assert_eq!(pool(&runner, P1), 4);

    answer(&mut runner, true);
    assert_eq!((tapped(&runner, &lands), pool(&runner, P1)), (0, 0));
    assert_eq!(legal_attackers(&mut runner), vec![creature]);
    runner
        .declare_attackers(&[(creature, AttackTarget::Player(P0))])
        .expect("the creature attacks");
    assert!(runner.state().objects[&creature].tapped);
}

/// CR 608.2g + CR 113.6m: two Plains can't pay {3}, but P1 may exile Elvish
/// Spirit Guide from their hand for the third mana first.
#[test]
fn overencumbered_payer_exiles_elvish_spirit_guide() {
    let Setup {
        mut scenario,
        aura,
        creature,
        lands,
    } = overencumbered(2);
    let guide = scenario
        .add_creature_to_hand_from_oracle(P1, "Elvish Spirit Guide", 2, 2, ELVISH_SPIRIT_GUIDE)
        .id();
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);

    let (_, _, by_object) = legal_actions_full(runner.state());
    assert_eq!(
        by_object.get(&guide),
        Some(&vec![GameAction::ActivateAbility {
            source_id: guide,
            ability_index: 0,
            payment_mode: Default::default(),
        }])
    );
    make_mana(&mut runner, guide, 0);
    assert_offer(&runner, aura, P1, Phase::BeginCombat);
    assert_eq!(runner.state().objects[&guide].zone, Zone::Exile);
    assert_eq!(pool(&runner, P1), 1);

    answer(&mut runner, true);
    assert_eq!((tapped(&runner, &lands), pool(&runner, P1)), (2, 0));
    assert_eq!(legal_attackers(&mut runner), vec![creature]);
    runner
        .declare_attackers(&[(creature, AttackTarget::Player(P0))])
        .expect("the creature attacks");
    assert!(runner.state().objects[&creature].tapped);
}

/// CR 118.3 + CR 118.12: P1 accepts without making the mana. The {4} can't be
/// paid, so P1 pays nothing and creatures can't attack.
#[test]
fn overencumbered_accepted_without_the_mana_stops_attacks() {
    let Setup {
        mut scenario,
        aura,
        lands,
        ..
    } = overencumbered(1);
    let ironworks = scenario
        .add_artifact_from_oracle(P1, "Krark-Clan Ironworks", KRARK_CLAN_IRONWORKS)
        .id();
    let mut runner = enchant_opponent(scenario, aura);
    to_trigger(&mut runner, aura, P1, Phase::BeginCombat);
    to_offer(&mut runner, aura, P1, Phase::BeginCombat);

    answer(&mut runner, true);
    assert_eq!((tapped(&runner, &lands), pool(&runner, P1)), (0, 0));
    let tokens = ["Clue Token", "Food Token", "Junk Token"].map(|name| token(&runner, name));
    for artifact in tokens.into_iter().chain([ironworks]) {
        assert!(runner.state().battlefield.contains(&artifact));
    }
    assert_eq!(legal_attackers(&mut runner), vec![]);
}

fn rogue_skycaptain(wage_counters: u32) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let rogue = scenario
        .add_creature_from_oracle(P0, "Rogue Skycaptain", 3, 4, ROGUE_SKYCAPTAIN)
        .id();
    scenario.with_counter(rogue, wage(), wage_counters);
    (scenario, rogue)
}

/// Rogue Skycaptain with one wage counter at the start of P0's turn, and
/// `lands` lands. Advanced to its upkeep trigger.
fn rogue_skycaptain_upkeep(lands: usize) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let (mut scenario, rogue) = rogue_skycaptain(1);
    let lands = add_plains(&mut scenario, P0, lands);
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    to_trigger(&mut runner, rogue, P0, Phase::Upkeep);
    (runner, rogue, lands)
}

fn wage() -> CounterType {
    CounterType::Generic("wage".to_string())
}

fn wage_counters(runner: &GameRunner, rogue: ObjectId) -> u32 {
    let counters = runner.state().objects[&rogue].counters(Reader::Outside);
    counters.get(&wage()).copied().unwrap_or(0)
}

/// CR 118.1 + CR 608.2c: the counter put on this upkeep is there when the
/// payment is counted, so two counters cost {4}.
#[test]
fn rogue_skycaptain_pays_for_each_wage_counter() {
    let (mut runner, rogue, lands) = rogue_skycaptain_upkeep(5);
    to_offer(&mut runner, rogue, P0, Phase::Upkeep);
    assert_eq!(wage_counters(&runner, rogue), 2);

    answer(&mut runner, true);
    assert_eq!(tapped(&runner, &lands), 4);
    assert_eq!(wage_counters(&runner, rogue), 2);
    assert_eq!(runner.state().objects[&rogue].controller, P0);
}

/// CR 118.3 + CR 608.2d: with three lands P0 can't pay {4}, so P0 isn't asked
/// and none of it is paid; the counters go and the opponent P0 chooses gains
/// control.
#[test]
fn rogue_skycaptain_unaffordable_payment_changes_control() {
    let (mut runner, rogue, lands) = rogue_skycaptain_upkeep(3);
    pass_until(&mut runner, |state| {
        !matches!(state.waiting_for, WaitingFor::Priority { .. })
    });
    match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player, options, ..
        } => assert_eq!((*player, options.as_slice()), (P0, &["1".to_string()][..])),
        other => panic!("expected the choice of an opponent, got {other:?}"),
    }
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P0, Phase::Upkeep)
    );
    assert_eq!(tapped(&runner, &lands), 0);
    assert_eq!(wage_counters(&runner, rogue), 0);

    runner
        .act(GameAction::ChooseOption {
            choice: "1".to_string(),
        })
        .expect("choose the opponent");
    assert_priority(&runner, P0, Phase::Upkeep);
    assert_eq!(runner.state().objects[&rogue].controller, P1);
}

/// Attack with nothing on P0's turn, then advance to `rogue`'s next trigger.
fn to_next_upkeep(runner: &mut GameRunner, rogue: ObjectId) {
    pass_until(runner, |state| {
        matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    runner.declare_attackers(&[]).expect("no creature attacks");
    to_trigger(runner, rogue, P0, Phase::Upkeep);
}

/// CR 603.5 + CR 608.2g: P0 has the game accept every offer. Five lands pay {2}
/// and then {4} that way; {6} also needs Krark-Clan Ironworks, so P0 is asked.
#[test]
fn rogue_skycaptain_remembered_accept_asks_when_ironworks_is_needed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let rogue = scenario
        .add_creature_from_oracle(P0, "Rogue Skycaptain", 3, 4, ROGUE_SKYCAPTAIN)
        .id();
    let ironworks = scenario
        .add_artifact_from_oracle(P0, "Krark-Clan Ironworks", KRARK_CLAN_IRONWORKS)
        .id();
    let lands = add_plains(&mut scenario, P0, 5);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Plains"; 4]);
    }
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    to_trigger(&mut runner, rogue, P0, Phase::Upkeep);
    to_offer(&mut runner, rogue, P0, Phase::Upkeep);
    runner
        .act(GameAction::DecideOptionalEffectAndRemember {
            choice: AutoMayChoice::Accept,
            scope: MayTriggerAutoChoiceScope::ExactInstance,
        })
        .expect("accept this and every later offer");
    assert_priority(&runner, P0, Phase::Upkeep);
    assert_eq!(tapped(&runner, &lands), 2);

    // `pass_until` rejects every prompt but priority.
    to_next_upkeep(&mut runner, rogue);
    pass_until(&mut runner, |state| state.stack.is_empty());
    assert_priority(&runner, P0, Phase::Upkeep);
    assert_eq!(tapped(&runner, &lands), 4);

    to_next_upkeep(&mut runner, rogue);
    to_offer(&mut runner, rogue, P0, Phase::Upkeep);
    assert_eq!(tapped(&runner, &lands), 0);
    sacrifice_for_mana(&mut runner, P0, ironworks, ironworks);
    assert_offer(&runner, rogue, P0, Phase::Upkeep);

    answer(&mut runner, true);
    assert_eq!((tapped(&runner, &lands), pool(&runner, P0)), (4, 0));
    assert_eq!(wage_counters(&runner, rogue), 3);
    assert_eq!(runner.state().objects[&rogue].controller, P0);
}

/// CR 608.2g: P0 can't pay {2} for each wage counter with the mana auto-tap
/// makes, but can by activating mana abilities by hand. P0 is asked, makes the
/// mana, pays all of it and keeps Rogue Skycaptain.
fn pays_by_hand(
    wage_counters: u32,
    plains: usize,
    add: impl Fn(&mut GameScenario) -> Vec<(ObjectId, usize)>,
) {
    let (mut scenario, rogue) = rogue_skycaptain(wage_counters);
    let lands = add_plains(&mut scenario, P0, plains);
    let activations = add(&mut scenario);
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    to_trigger(&mut runner, rogue, P0, Phase::Upkeep);
    to_offer(&mut runner, rogue, P0, Phase::Upkeep);

    for (source, ability_index) in activations {
        make_mana(&mut runner, source, ability_index);
        assert_offer(&runner, rogue, P0, Phase::Upkeep);
    }
    answer(&mut runner, true);
    assert_eq!((tapped(&runner, &lands), pool(&runner, P0)), (plains, 0));
    assert_eq!(runner.state().objects[&rogue].controller, P0);
}

/// {4}: the Plains pays for the first Signet, which pays for the second, which
/// pays for the third.
#[test]
fn payment_offer_counts_signets_that_pay_for_each_other() {
    pays_by_hand(1, 1, |scenario| {
        (0..3)
            .map(|_| {
                let signet = scenario.add_artifact_from_oracle(P0, "Boros Signet", BOROS_SIGNET);
                (signet.id(), 0)
            })
            .collect()
    });
}

/// {4}: CR 107.1c: P0 chooses how many storage counters to remove.
#[test]
fn payment_offer_counts_a_chosen_number_of_storage_counters() {
    let storage = CounterType::Generic("storage".to_string());
    let (mut scenario, rogue) = rogue_skycaptain(1);
    let vault = scenario
        .add_land_from_oracle(P0, "Bottomless Vault", BOTTOMLESS_VAULT)
        .id();
    scenario.with_counter(vault, storage.clone(), 5);
    let mut runner = scenario.build();
    runner.advance_to_upkeep();
    to_trigger(&mut runner, rogue, P0, Phase::Upkeep);
    to_offer(&mut runner, rogue, P0, Phase::Upkeep);

    runner
        .act(GameAction::ActivateAbility {
            source_id: vault,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .expect("activate Bottomless Vault at the offer");
    match runner.state().waiting_for {
        WaitingFor::PayAmountChoice {
            player,
            resource: PayableResource::Counters,
            min,
            max,
            source_id,
            ..
        } => assert_eq!((player, min, max, source_id), (P0, 0, 5, vault)),
        ref other => panic!("expected the counter choice, got {other:?}"),
    }
    runner
        .act(GameAction::SubmitPayAmount { amount: 4 })
        .expect("remove four of the five counters");
    assert_offer(&runner, rogue, P0, Phase::Upkeep);

    answer(&mut runner, true);
    assert_eq!(pool(&runner, P0), 0);
    assert_eq!(runner.state().objects[&rogue].controller, P0);
    assert_eq!(
        runner.state().objects[&vault]
            .counters(Reader::Outside)
            .get(&storage),
        Some(&1)
    );
}

/// {4}: the second ability of Crystal Vein adds {C}{C}.
#[test]
fn payment_offer_counts_the_larger_ability_of_a_land() {
    pays_by_hand(1, 2, |scenario| {
        let vein = scenario.add_land_from_oracle(P0, "Crystal Vein", CRYSTAL_VEIN);
        vec![(vein.id(), 1)]
    });
}

/// {4}: Horn of Ramos taps for {G} and is then sacrificed for {G}.
#[test]
fn payment_offer_counts_both_abilities_of_an_artifact() {
    pays_by_hand(1, 2, |scenario| {
        let horn = scenario
            .add_artifact_from_oracle(P0, "Horn of Ramos", HORN_OF_RAMOS)
            .id();
        vec![(horn, 0), (horn, 1)]
    });
}

/// {8}: seven Plains make {W} seven times, {3} of it pays for Doubling Cube,
/// and the other four are doubled.
#[test]
fn payment_offer_counts_doubling_cube() {
    pays_by_hand(3, 0, |scenario| {
        let lands = add_plains(scenario, P0, 7);
        let cube = scenario
            .add_artifact_from_oracle(P0, "Doubling Cube", DOUBLING_CUBE)
            .id();
        lands.into_iter().chain([cube]).map(|id| (id, 0)).collect()
    });
}
