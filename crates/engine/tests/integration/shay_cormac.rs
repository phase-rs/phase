//! Shay Cormac and Hammerheim: effects that remove a whole keyword family
//! ("protection", "ward", "all landwalk abilities") whatever the quality, cost
//! or land type of each instance.
//!
//! Both cards are built from their verbatim Oracle text, so the live parser runs
//! in every test. The other cards come from the committed fixture.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, KeywordKind};
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SHAY_CORMAC: &str = "{1}: Permanents your opponents control lose hexproof, indestructible, protection, shroud, and ward until end of turn.\nWhenever a creature an opponent controls becomes the target of a spell or ability you control, put a bounty counter on that creature.\nWhenever a creature with a bounty counter on it dies, put two +1/+1 counters on Shay Cormac.";
const HAMMERHEIM: &str =
    "{T}: Add {R}.\n{T}: Target creature loses all landwalk abilities until end of turn.";

fn at(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    scenario
}

fn add_shay(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Shay Cormac", 1, 1, SHAY_CORMAC)
        .id()
}

fn add_card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = crate::support::shared_card_db().expect("card fixture");
    scenario.add_real_card(player, name, zone, db)
}

fn add_lands(scenario: &mut GameScenario, player: PlayerId, color: ManaColor, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(player, color);
    }
}

/// P0 controls Shay Cormac and four Swamps, with Murder in hand.
fn add_default_board(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let shay = add_shay(scenario, P0);
    let murder = add_card(scenario, P0, "Murder", Zone::Hand);
    add_lands(scenario, P0, ManaColor::Black, 4);
    (shay, murder)
}

/// Hand the turn to P1, in the scenario's current phase.
fn make_p1_active(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
}

fn assert_priority(runner: &GameRunner, expected: PlayerId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == expected),
        "expected {expected:?} to have priority, got {:?}",
        runner.state().waiting_for
    );
}

fn pass(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("pass priority");
}

/// The first ability of Shay Cormac, activated and resolved.
fn activate_shay(runner: &mut GameRunner, shay: ObjectId) {
    runner.activate(shay, 0).resolve();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Announce `spell`, read its legal targets, and take the announcement back.
fn legal_targets(runner: &mut GameRunner, spell: ObjectId) -> Vec<ObjectId> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the spell");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let targets = target_slots[0]
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the announcement");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    targets
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn counters(runner: &GameRunner, object: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn bounties(runner: &GameRunner, object: ObjectId) -> u32 {
    counters(runner, object, &CounterType::Generic("bounty".to_string()))
}

fn has_kind(runner: &GameRunner, object: ObjectId, kind: KeywordKind) -> bool {
    runner.state().objects[&object]
        .keywords
        .iter()
        .any(|keyword| keyword.kind() == kind)
}

fn assert_ward_prompt(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ),
        "expected the ward payment prompt for P0, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 113.10b + CR 702.16b + CR 702.16g + CR 702.16j: "lose protection" removes
/// every protection ability, including both of Mirran Crusader's ("protection
/// from black and from green").
#[test]
fn protection_of_every_quality_is_lost() {
    let mut scenario = at(Phase::PreCombatMain);
    let (shay, murder) = add_default_board(&mut scenario);
    let beast_within = add_card(&mut scenario, P0, "Beast Within", Zone::Hand);
    // Two Forests: one may pay for Shay Cormac's ability.
    add_lands(&mut scenario, P0, ManaColor::Green, 2);
    let creatures = [
        "Grizzly Bears",
        "White Knight",
        "Mirran Crusader",
        "Progenitus",
    ]
    .map(|name| add_card(&mut scenario, P1, name, Zone::Battlefield));
    let [bears, knight, _, _] = creatures;
    let mut runner = scenario.build();

    let targetable = |runner: &mut GameRunner, spell: ObjectId| -> Vec<ObjectId> {
        let targets = legal_targets(runner, spell);
        creatures
            .into_iter()
            .filter(|id| targets.contains(id))
            .collect()
    };

    // Black Murder, then green Beast Within.
    assert_eq!(targetable(&mut runner, murder), [bears]);
    assert_eq!(targetable(&mut runner, beast_within), [bears, knight]);

    activate_shay(&mut runner, shay);

    assert_eq!(targetable(&mut runner, murder), creatures);
    assert_eq!(targetable(&mut runner, beast_within), creatures);

    runner.cast(murder).target_object(knight).resolve();
    assert_eq!(zone(&runner, knight), Zone::Graveyard);
}

/// CR 702.21a: "lose ward" removes ward whatever its cost.
#[test]
fn ward_is_lost_whatever_its_cost() {
    for activated in [false, true] {
        let mut scenario = at(Phase::PreCombatMain);
        let (shay, murder) = add_default_board(&mut scenario);
        let shieldmage = add_card(&mut scenario, P1, "Owlin Shieldmage", Zone::Battlefield);
        let mut runner = scenario.build();
        let life = runner.life(P0);
        if activated {
            activate_shay(&mut runner, shay);
        }

        runner.cast(murder).target_object(shieldmage).resolve();

        if activated {
            assert_priority(&runner, P0);
            assert!(runner.state().stack.is_empty());
            assert_eq!(zone(&runner, shieldmage), Zone::Graveyard);
            assert_eq!(runner.life(P0), life);
        } else {
            assert_ward_prompt(&runner);
        }
    }
}

/// CR 514.2: the loss ends in the cleanup step.
#[test]
fn the_loss_ends_at_end_of_turn() {
    let mut scenario = at(Phase::PostCombatMain);
    let (shay, murder) = add_default_board(&mut scenario);
    let knight = add_card(&mut scenario, P1, "White Knight", Zone::Battlefield);
    let shieldmage = add_card(&mut scenario, P1, "Owlin Shieldmage", Zone::Battlefield);
    let mut runner = scenario.build();

    activate_shay(&mut runner, shay);
    assert!(legal_targets(&mut runner, murder).contains(&knight));
    assert!(!has_kind(&runner, shieldmage, KeywordKind::Ward));

    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert_priority(&runner, P1);
    pass(&mut runner);
    assert_priority(&runner, P0);

    let targets = legal_targets(&mut runner, murder);
    assert!(!targets.contains(&knight), "protection must be back");
    assert!(targets.contains(&shieldmage));
    runner.cast(murder).target_object(shieldmage).resolve();
    assert_ward_prompt(&runner);
}

/// "Permanents your opponents control": the activating player's own
/// permanents keep their abilities.
#[test]
fn own_permanents_keep_protection() {
    let mut scenario = at(Phase::PreCombatMain);
    let (shay, _) = add_default_board(&mut scenario);
    let own_knight = add_card(&mut scenario, P0, "White Knight", Zone::Battlefield);
    let their_knight = add_card(&mut scenario, P1, "White Knight", Zone::Battlefield);
    let their_murder = add_card(&mut scenario, P1, "Murder", Zone::Hand);
    add_lands(&mut scenario, P1, ManaColor::Black, 3);
    let mut runner = scenario.build();

    activate_shay(&mut runner, shay);
    pass(&mut runner);
    assert_priority(&runner, P1);

    let targets = legal_targets(&mut runner, their_murder);
    assert!(targets.contains(&their_knight));
    assert!(targets.contains(&shay));
    assert!(!targets.contains(&own_knight));
}

/// CR 611.2c + CR 613.7b: protection gained after the ability resolved has
/// the later timestamp and survives.
#[test]
fn protection_gained_later_survives() {
    let mut scenario = at(Phase::PreCombatMain);
    let (shay, murder) = add_default_board(&mut scenario);
    let bears = add_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let knight = add_card(&mut scenario, P1, "White Knight", Zone::Battlefield);
    let gods_willing = add_card(&mut scenario, P1, "Gods Willing", Zone::Hand);
    add_lands(&mut scenario, P1, ManaColor::White, 1);
    let mut runner = scenario.build();

    activate_shay(&mut runner, shay);
    pass(&mut runner);
    assert_priority(&runner, P1);
    runner
        .cast(gods_willing)
        .target_object(bears)
        .choose_option("Black")
        .resolve();
    assert_priority(&runner, P0);
    assert_eq!(zone(&runner, gods_willing), Zone::Graveyard);

    let targets = legal_targets(&mut runner, murder);
    assert!(!targets.contains(&bears), "the later grant must survive");
    assert!(
        targets.contains(&knight),
        "the earlier loss must still apply"
    );
}

/// CR 611.2c: the affected set is fixed when the ability resolves, so a
/// permanent that enters later keeps its protection.
#[test]
fn a_permanent_entering_later_keeps_protection() {
    let mut scenario = at(Phase::PreCombatMain);
    let (shay, murder) = add_default_board(&mut scenario);
    let crusader = add_card(&mut scenario, P1, "Mirran Crusader", Zone::Battlefield);
    let knight = add_card(&mut scenario, P1, "White Knight", Zone::Hand);
    add_lands(&mut scenario, P1, ManaColor::White, 2);
    let mut runner = scenario.build();
    make_p1_active(&mut runner);

    pass(&mut runner);
    assert_priority(&runner, P0);
    activate_shay(&mut runner, shay);
    assert_priority(&runner, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    runner.cast(knight).resolve();
    assert_eq!(zone(&runner, knight), Zone::Battlefield);
    pass(&mut runner);
    assert_priority(&runner, P0);

    let targets = legal_targets(&mut runner, murder);
    assert!(targets.contains(&crusader));
    assert!(!targets.contains(&knight));
}

/// CR 603.3: the bounty trigger goes on the stack above the spell that
/// caused it and resolves first.
#[test]
fn the_bounty_trigger_resolves_before_the_spell() {
    let mut scenario = at(Phase::PreCombatMain);
    let (_, murder) = add_default_board(&mut scenario);
    let bears = add_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.cast(murder).target_object(bears).commit();
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(bounties(&runner, bears), 0);
    runner.resolve_top();

    assert_eq!(bounties(&runner, bears), 1);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(zone(&runner, murder), Zone::Stack);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
}

/// CR 603.3: the trigger is independent of the spell, so it resolves even
/// if that spell is countered.
#[test]
fn the_bounty_trigger_resolves_after_the_spell_is_countered() {
    let mut scenario = at(Phase::PreCombatMain);
    let (_, murder) = add_default_board(&mut scenario);
    let bears = add_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let counterspell = add_card(&mut scenario, P1, "Counterspell", Zone::Hand);
    add_lands(&mut scenario, P1, ManaColor::Blue, 2);
    let mut runner = scenario.build();

    runner.cast(murder).target_object(bears).commit();
    assert_eq!(runner.state().stack.len(), 2);
    pass(&mut runner);
    assert_priority(&runner, P1);
    runner.cast(counterspell).target_object(murder).commit();
    assert_eq!(runner.state().stack.len(), 3);
    runner.resolve_top();

    assert_eq!(zone(&runner, murder), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(bounties(&runner, bears), 0);
    runner.resolve_top();

    assert!(runner.state().stack.is_empty());
    assert_eq!(bounties(&runner, bears), 1);
    assert_eq!(zone(&runner, bears), Zone::Battlefield);
}

/// "A spell or ability you control": an activated ability's target gets a
/// bounty counter too, before that ability resolves (CR 603.3).
#[test]
fn an_activated_ability_gives_its_target_a_bounty() {
    let mut scenario = at(Phase::PreCombatMain);
    add_shay(&mut scenario, P0);
    let pyromancer = add_card(&mut scenario, P0, "Prodigal Pyromancer", Zone::Battlefield);
    let bears = add_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Prodigal Pyromancer");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bears)],
        })
        .expect("target the opponent's creature");
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(bounties(&runner, bears), 0);
    runner.resolve_top();

    assert_eq!(bounties(&runner, bears), 1);
    assert_eq!(runner.state().stack.len(), 1);
}

/// "A creature an opponent controls": targeting your own creature does not
/// trigger the second ability.
#[test]
fn targeting_your_own_creature_adds_no_bounty() {
    let mut scenario = at(Phase::PreCombatMain);
    let (_, murder) = add_default_board(&mut scenario);
    let bears = add_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.cast(murder).target_object(bears).commit();

    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(zone(&runner, murder), Zone::Stack);
    assert_eq!(bounties(&runner, bears), 0);
}

/// CR 603.10a + CR 700.4: the dies trigger looks back for any bounty
/// counter, not just one from the same Shay Cormac.
#[test]
fn any_bounty_counter_feeds_every_shay_cormac() {
    let mut scenario = at(Phase::PreCombatMain);
    let (own_shay, first_murder) = add_default_board(&mut scenario);
    let second_murder = add_card(&mut scenario, P0, "Murder", Zone::Hand);
    add_lands(&mut scenario, P0, ManaColor::Black, 2);
    let their_shay = add_shay(&mut scenario, P1);
    let own_bears = add_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let their_bears = add_card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    let plus_counters = |runner: &GameRunner| {
        [own_shay, their_shay].map(|shay| counters(runner, shay, &CounterType::Plus1Plus1))
    };

    runner
        .cast(first_murder)
        .target_object(their_bears)
        .resolve();
    assert_eq!(zone(&runner, their_bears), Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_eq!(plus_counters(&runner), [2, 2]);

    runner
        .cast(second_murder)
        .target_object(own_bears)
        .resolve();
    assert_eq!(zone(&runner, own_bears), Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_eq!(plus_counters(&runner), [2, 2], "it had no bounty counter");
}

/// CR 704.5g: damage stays marked, so losing indestructible later in the
/// turn lets that damage destroy the creature.
#[test]
fn marked_damage_destroys_a_creature_that_loses_indestructible() {
    let mut scenario = at(Phase::PreCombatMain);
    let shay = add_shay(&mut scenario, P0);
    let shock = add_card(&mut scenario, P0, "Shock", Zone::Hand);
    add_lands(&mut scenario, P0, ManaColor::Red, 1);
    add_lands(&mut scenario, P0, ManaColor::Black, 1);
    let myr = add_card(&mut scenario, P1, "Darksteel Myr", Zone::Battlefield);
    let mut runner = scenario.build();

    runner.cast(shock).target_object(myr).resolve();
    assert_eq!(zone(&runner, myr), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&myr].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(bounties(&runner, myr), 1);

    activate_shay(&mut runner, shay);

    assert_eq!(zone(&runner, myr), Zone::Graveyard);
    assert_eq!(counters(&runner, shay, &CounterType::Plus1Plus1), 2);
}

/// CR 702.14c + CR 509.1b: a creature that lost all landwalk abilities can
/// be blocked by a player who controls the land.
#[test]
fn hammerheim_lets_a_landwalker_be_blocked() {
    for activated in [false, true] {
        let mut scenario = at(Phase::PreCombatMain);
        let wraith = add_card(&mut scenario, P1, "Bog Wraith", Zone::Battlefield);
        let knight = add_card(&mut scenario, P1, "White Knight", Zone::Battlefield);
        let hammerheim = scenario
            .add_land_from_oracle(P0, "Hammerheim", HAMMERHEIM)
            .id();
        add_lands(&mut scenario, P0, ManaColor::Black, 1);
        let bears = add_card(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
        let mut runner = scenario.build();
        make_p1_active(&mut runner);

        runner.pass_both_players();
        runner
            .declare_attackers(&[
                (wraith, AttackTarget::Player(P0)),
                (knight, AttackTarget::Player(P0)),
            ])
            .expect("declare both attackers");
        assert_eq!(runner.state().phase, Phase::DeclareAttackers);
        assert_priority(&runner, P1);
        if activated {
            pass(&mut runner);
            assert_priority(&runner, P0);
            runner
                .activate(hammerheim, 1)
                .target_object(wraith)
                .resolve();
            assert_priority(&runner, P1);
        }
        runner.pass_both_players();

        let WaitingFor::DeclareBlockers {
            player: P0,
            valid_block_targets,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P0's block prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        let blockable = &valid_block_targets[&bears];
        assert!(blockable.contains(&knight));
        assert_eq!(blockable.contains(&wraith), activated);
        assert_eq!(
            runner.declare_blockers(&[(bears, wraith)]).is_ok(),
            activated
        );
    }
}

/// Losing landwalk removes no other keyword.
#[test]
fn hammerheim_leaves_other_keywords() {
    let mut scenario = at(Phase::PreCombatMain);
    let hammerheim = scenario
        .add_land_from_oracle(P0, "Hammerheim", HAMMERHEIM)
        .id();
    let dragonfly = scenario
        .add_creature(P1, "Bayou Dragonfly", 1, 1)
        .from_oracle_text_with_keywords(
            &["Flying", "Landwalk", "Swampwalk"],
            "Flying; swampwalk (This creature can't be blocked as long as defending player controls a Swamp.)",
        )
        .id();
    let mut runner = scenario.build();
    let swampwalk = Keyword::Landwalk("Swamp".into());
    let before = &runner.state().objects[&dragonfly].keywords;
    assert!(before.contains(&swampwalk) && before.contains(&Keyword::Flying));

    runner
        .activate(hammerheim, 1)
        .target_object(dragonfly)
        .resolve();

    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().transient_continuous_effects.len(), 1);
    let after = &runner.state().objects[&dragonfly].keywords;
    assert!(!after.contains(&swampwalk));
    assert!(after.contains(&Keyword::Flying));
}
