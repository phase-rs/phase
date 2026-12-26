//! CR 615.12 through printed spells, combat, and the damage replacement pipeline.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::types::ability::{PreventionAmount, ShieldKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const LEYLINE: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nPlayers can't gain life.\nDamage can't be prevented.";
const BALOTH: &str = "This spell can't be countered.\nTrample, haste\nCreature spells you control can't be countered.\nCombat damage can't be prevented.";
const QUESTING_BEAST: &str = "Vigilance, deathtouch, haste\nQuesting Beast can't be blocked by creatures with power 2 or less.\nCombat damage that would be dealt by creatures you control can't be prevented.\nWhenever Questing Beast deals combat damage to an opponent, it deals that much damage to target planeswalker that player controls.";
const HOLY_DAY: &str = "Prevent all combat damage that would be dealt this turn.";
const MENDING_HANDS: &str =
    "Prevent the next 4 damage that would be dealt to any target this turn.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";
const BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const POLUKRANOS: &str = "Polukranos enters with six +1/+1 counters on it. It escapes with twelve +1/+1 counters on it instead.\nIf damage would be dealt to Polukranos while it has a +1/+1 counter on it, prevent that damage and remove that many +1/+1 counters from it.\n{1}{B}{G}: Polukranos fights another target creature.\nEscape—{4}{B}{G}, Exile six other cards from your graveyard.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Plains", "Plains"]);
    scenario.with_library_top(P1, &["Plains", "Plains"]);
    scenario
}

fn instant(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn leyline(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Leyline of Punishment", LEYLINE)
        .id()
}

fn baloth(scenario: &mut GameScenario) {
    scenario
        .add_creature(P0, "Frenzied Baloth", 3, 2)
        .from_oracle_text_with_keywords(&["Trample", "Haste"], BALOTH);
}

fn settled(outcome: &CastOutcome) {
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

fn attack(
    runner: &mut GameRunner,
    attacker: ObjectId,
    defender: PlayerId,
    holy_day: ObjectId,
) -> i32 {
    settled(&runner.cast(holy_day).resolve());
    assert!(
        !runner.state().pending_damage_replacements.is_empty(),
        "Holy Day installed a shield"
    );
    let life_before = runner.life(defender);
    runner.advance_to_combat();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .expect("declare attacker");
    let mut outcome = runner.combat_damage();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).expect("declare no blockers");
        outcome = runner.combat_damage();
    }
    assert!(matches!(
        outcome.state().phase,
        Phase::EndCombat | Phase::PostCombatMain
    ));
    runner.life(defender) - life_before
}

#[test]
fn leyline_disables_holy_day_on_consecutive_turns_until_destroyed() {
    for with_leyline in [false, true] {
        let mut scenario = scenario();
        let leyline = with_leyline.then(|| leyline(&mut scenario));
        let bear0 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let bear1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let holy_days = [
            instant(&mut scenario, P0, "Holy Day", HOLY_DAY),
            instant(&mut scenario, P1, "Holy Day", HOLY_DAY),
            instant(&mut scenario, P0, "Holy Day", HOLY_DAY),
        ];
        let disenchant = instant(&mut scenario, P0, "Disenchant", DISENCHANT);
        let mut runner = scenario.build();

        let expected_loss = if with_leyline { -2 } else { 0 };
        assert_eq!(
            attack(&mut runner, bear0, P1, holy_days[0]),
            expected_loss,
            "first turn"
        );
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P1);
        assert_eq!(
            attack(&mut runner, bear1, P0, holy_days[1]),
            expected_loss,
            "following turn"
        );

        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P0);
        if let Some(leyline) = leyline {
            settled(&runner.cast(disenchant).target_object(leyline).resolve());
            assert_eq!(runner.state().objects[&leyline].zone, Zone::Graveyard);
        }
        assert_eq!(
            attack(&mut runner, bear0, P1, holy_days[2]),
            0,
            "after departure"
        );
    }
}

fn shield_player(runner: &mut GameRunner, hands: ObjectId) {
    settled(&runner.cast(hands).target_player(P1).resolve());
    assert_eq!(runner.state().pending_damage_replacements.len(), 1);
}

#[test]
fn leyline_allows_shock_without_spending_mending_hands() {
    let mut scenario = scenario();
    leyline(&mut scenario);
    let hands = instant(&mut scenario, P0, "Mending Hands", MENDING_HANDS);
    let shock = instant(&mut scenario, P0, "Shock", SHOCK);
    let mut runner = scenario.build();

    shield_player(&mut runner, hands);
    let original_shield = ShieldKind::Prevention {
        amount: PreventionAmount::Next(4),
    };
    assert_eq!(
        runner.state().pending_damage_replacements[0].shield_kind,
        original_shield
    );
    let outcome = runner.cast(shock).target_player(P1).resolve();
    settled(&outcome);
    assert_eq!(
        outcome.state().players[1].life,
        18,
        "Shock bypassed Mending Hands"
    );
    assert_eq!(outcome.state().pending_damage_replacements.len(), 1);
    assert_eq!(
        outcome.state().pending_damage_replacements[0].shield_kind,
        original_shield
    );
}

#[test]
fn baloth_disables_holy_day_but_allows_mending_hands_to_stop_shock() {
    let mut scenario = scenario();
    baloth(&mut scenario);
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let shielded = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let hands = instant(&mut scenario, P0, "Mending Hands", MENDING_HANDS);
    let shock = instant(&mut scenario, P0, "Shock", SHOCK);
    let holy_day = instant(&mut scenario, P0, "Holy Day", HOLY_DAY);
    let mut runner = scenario.build();

    settled(&runner.cast(hands).target_object(shielded).resolve());
    let outcome = runner.cast(shock).target_object(shielded).resolve();
    settled(&outcome);
    assert_eq!(
        outcome.state().objects[&shielded].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(outcome.state().objects[&shielded].zone, Zone::Battlefield);
    assert!(outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::DamagePrevented { amount: 2, .. })));
    assert_eq!(
        attack(&mut runner, attacker, P1, holy_day),
        -2,
        "Baloth bypassed Holy Day"
    );
}

#[test]
fn leyline_keeps_polukranos_counter_removal_after_lightning_bolt() {
    let mut scenario = scenario();
    leyline(&mut scenario);
    let polukranos = scenario
        .add_creature_from_oracle(P1, "Polukranos, Unchained", 0, 0, POLUKRANOS)
        .as_legendary()
        .id();
    scenario.with_counter(polukranos, CounterType::Plus1Plus1, 6);
    let bolt = instant(&mut scenario, P0, "Lightning Bolt", BOLT);
    let mut runner = scenario.build();

    let outcome = runner.cast(bolt).target_object(polukranos).resolve();
    settled(&outcome);
    let damage = outcome
        .events()
        .iter()
        .position(|event| {
            matches!(event, GameEvent::DamageDealt {
            source_id, target: TargetRef::Object(target), amount: 3, ..
        } if *source_id == bolt && *target == polukranos)
        })
        .expect("Lightning Bolt dealt three damage to Polukranos");
    let removal = outcome
        .events()
        .iter()
        .position(|event| {
            matches!(event, GameEvent::CounterRemoved {
            object_id, counter_type: CounterType::Plus1Plus1, count: 3, ..
        } if *object_id == polukranos)
        })
        .expect("Polukranos removed three counters");
    assert!(damage < removal);
    assert_eq!(outcome.state().objects[&polukranos].zone, Zone::Graveyard);
}

#[test]
fn questing_beast_bypasses_holy_day_only_for_its_controllers_creatures() {
    let mut scenario = scenario();
    let beast = scenario
        .add_creature(P0, "Questing Beast", 4, 4)
        .from_oracle_text_with_keywords(&["Vigilance", "Deathtouch", "Haste"], QUESTING_BEAST)
        .as_legendary()
        .id();
    let opponent = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let first_holy_day = instant(&mut scenario, P1, "Holy Day", HOLY_DAY);
    let second_holy_day = instant(&mut scenario, P1, "Holy Day", HOLY_DAY);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("pass to Holy Day caster");

    assert_eq!(
        attack(&mut runner, beast, P1, first_holy_day),
        -4,
        "Questing Beast bypassed Holy Day"
    );
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        attack(&mut runner, opponent, P0, second_holy_day),
        0,
        "Holy Day prevented the opposing creature's damage"
    );
}

#[test]
fn malignus_prevents_damage_prevention_only_for_its_own_incarnation() {
    const MALIGNUS: &str = "Malignus's power and toughness are each equal to half the highest life total among your opponents, rounded up.\nDamage that would be dealt by this creature can't be prevented.";
    const ARCBOND: &str = "Choose target creature. Whenever that creature is dealt damage this turn, it deals that much damage to each other creature and each player.";
    const CLOUDSHIFT: &str =
        "Exile target creature you control, then return that card to the battlefield under your control.";

    for blink in [false, true] {
        let mut scenario = scenario();
        let malignus = scenario
            .add_creature_from_oracle(P0, "Malignus", 0, 0, MALIGNUS)
            .id();
        let arcbond = instant(&mut scenario, P0, "Arcbond", ARCBOND);
        let shock = instant(&mut scenario, P0, "Shock", SHOCK);
        let cloudshift = instant(&mut scenario, P0, "Cloudshift", CLOUDSHIFT);
        let hands = instant(&mut scenario, P0, "Mending Hands", MENDING_HANDS);
        let mut runner = scenario.build();
        let original_incarnation = runner.state().objects[&malignus].incarnation;

        shield_player(&mut runner, hands);
        settled(&runner.cast(arcbond).target_object(malignus).resolve());
        runner.cast(shock).target_object(malignus).commit();
        runner
            .act(GameAction::PassPriority)
            .expect("pass over Shock");
        runner.act(GameAction::PassPriority).expect("resolve Shock");
        assert_eq!(
            runner.state().objects[&malignus].damage_marked(Reader::Outside),
            2
        );
        assert_eq!(
            runner.state().stack.len(),
            1,
            "Arcbond's delayed trigger is pending"
        );

        if blink {
            runner.cast(cloudshift).target_object(malignus).commit();
            runner.resolve_top();
            assert_eq!(runner.state().objects[&cloudshift].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&malignus].zone, Zone::Battlefield);
            assert_ne!(
                runner.state().objects[&malignus].incarnation,
                original_incarnation
            );
            assert_eq!(runner.state().stack.len(), 1);
        }

        runner
            .act(GameAction::PassPriority)
            .expect("pass over Arcbond's trigger");
        let events = runner
            .act(GameAction::PassPriority)
            .expect("resolve Arcbond's trigger")
            .events;
        assert_eq!(
            runner.life(P0),
            18,
            "Arcbond deals two to the unshielded player"
        );
        assert_eq!(
            runner.life(P1),
            if blink { 20 } else { 18 },
            "Mending Hands protects P1 only from the departed Malignus"
        );
        assert_eq!(runner.state().pending_damage_replacements.len(), 1);
        assert_eq!(
            runner.state().pending_damage_replacements[0].shield_kind,
            ShieldKind::Prevention {
                amount: PreventionAmount::Next(if blink { 2 } else { 4 }),
            }
        );
        assert_eq!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::DamagePrevented { source_id, target: TargetRef::Player(player), amount: 2, .. }
                    if *source_id == malignus && *player == P1
            )),
            blink
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

fn assert_base_damage_with_one_target(name: &str, oracle: &str) {
    let mut scenario = scenario();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let life_before = runner.life(P1);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce spell");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choose the damage recipient");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{name} should ask for exactly one target, got {} after choosing it",
        runner.state().waiting_for.variant_name()
    );
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.life(P1), life_before - 4);
}

#[test]
fn alternate_unpreventable_damage_arrow_storm_without_raid() {
    assert_base_damage_with_one_target(
        "Arrow Storm",
        "Arrow Storm deals 4 damage to any target.\nRaid — If you attacked this turn, instead Arrow Storm deals 5 damage to that permanent or player and the damage can't be prevented.",
    );
}

#[test]
fn alternate_unpreventable_damage_lightning_surge_without_threshold() {
    assert_base_damage_with_one_target(
        "Lightning Surge",
        "Lightning Surge deals 4 damage to any target.\nThreshold — If there are seven or more cards in your graveyard, instead Lightning Surge deals 6 damage to that permanent or player and the damage can't be prevented.\nFlashback {5}{R}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
    );
}
