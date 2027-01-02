//! "You don't control" takes in everything another player controls, a teammate's
//! objects included. CR 102.3: in a team game a teammate is not an opponent, so
//! "an opponent controls" is the narrower phrase.
//!
//! Two-Headed Giant seating: P0 + P1 against P2 + P3 (CR 810.1). Each card is
//! built from its printed Oracle text; the other creatures are textless, with
//! chosen power and toughness, so damage shows who was hit.

use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const WARBRIAR_BLESSING: &str = "Enchant creature you control\nWhen this Aura enters, enchanted creature fights up to one target creature you don't control. (Each deals damage equal to its power to the other.)\nEnchanted creature gets +0/+2.";
const SMELL_FEAR: &str = "Proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)\nTarget creature you control fights up to one target creature you don't control.";
const THORN_MAMMOTH: &str = "Trample\nWhenever this creature or another creature you control enters, this creature fights up to one target creature you don't control.";
const SLINZA: &str = "Beast spells you cast cost {2} less to cast.\nEach other Beast creature you control enters with an additional +1/+1 counter on it.\nWhenever Slinza or another creature with power 4 or greater enters, you may pay {1}{R/G}. When you do, Slinza fights target creature you don't control.";
const STUMP_STOMP: &str = "Target creature you control deals damage equal to its power to target creature or planeswalker you don't control.";
const AGGRESSIVE_INSTINCT: &str = "Target creature you control deals damage equal to its power to target creature you don't control.";
const TITANIC_BRAWL: &str = "This spell costs {1} less to cast if it targets a creature you control with a +1/+1 counter on it.\nTarget creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";
const JOUST: &str = "Choose target creature you control and target creature you don't control. The creature you control gets +2/+1 until end of turn if it's a Knight. Then those creatures fight each other. (Each deals damage equal to its power to the other.)";
const SYLVAN_SMITE: &str = "Put a +1/+1 counter on target creature you control if you weren't the starting player. Then that creature deals damage equal to its power to target creature you don't control.";
const PEEL_FROM_REALITY: &str = "Return target creature you control and target creature you don't control to their owners' hands.";
const AETHER_TRADEWINDS: &str = "Return target permanent you control and target permanent you don't control to their owners' hands.";
const BOOM: &str = "Destroy target land you control and target land you don't control.";
const ROCKY_REBUKE: &str = "Target creature you control deals damage equal to its power to target creature an opponent controls.";
const PLAGUE_WIND: &str = "Destroy all creatures you don't control. They can't be regenerated.";
const GRAVE_BETRAYAL: &str = "Whenever a creature you don't control dies, return it to the battlefield under your control with an additional +1/+1 counter on it at the beginning of the next end step. That creature is a black Zombie in addition to its other colors and types.";
const COUNTERFLUX: &str = "This spell can't be countered.\nCounter target spell you don't control.\nOverload {1}{U}{U}{R} (You may cast this spell for its overload cost. If you do, change \"target\" in its text to \"each.\")";
const ENERGY_FIELD: &str = "Prevent all damage that would be dealt to you by sources you don't control.\nWhen a card is put into your graveyard from anywhere, sacrifice this enchantment.";
const CAPTURED_BY_THE_CONSULATE: &str = "Enchant creature you don't control\nEnchanted creature can't attack.\nWhenever an opponent casts a spell, if it has a single target, change the target to enchanted creature if able.";
const SEATOWER_IMPRISONMENT: &str = "Enchant creature or planeswalker you don't control\nWhen this Aura enters, conjure a card named Soldiers of the Watch onto the battlefield.\nEnchanted permanent can't attack or block, and its activated abilities can't be activated.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const NIMBLE_OBSTRUCTIONIST: &str = "Flash\nFlying\nCycling {2}{U} ({2}{U}, Discard this card: Draw a card.)\nWhen you cycle this card, counter target activated or triggered ability you don't control.";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const MURDER: &str = "Destroy target creature.";

/// A 2/9 creature for P0 and a 3/9 for everyone else, P0 to act in their main phase.
struct Table {
    sc: GameScenario,
    mine: ObjectId,
    teammates: ObjectId,
    theirs: [ObjectId; 2],
}

fn table() -> Table {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 12141);
    sc.at_phase(Phase::PreCombatMain);
    let [mine, teammates, p2s, p3s] = [(P0, 2), (P1, 3), (P2, 3), (P3, 3)]
        .map(|(player, power)| sc.add_vanilla(player, power, 9));
    Table {
        sc,
        mine,
        teammates,
        theirs: [p2s, p3s],
    }
}

fn aura_in_hand(sc: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    sc.add_spell_to_hand(P0, name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], oracle)
        .id()
}

/// The spell's owner casts it. CR 805.5a: a teammate of the player with priority may.
fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let (caster, card_id) = {
        let card = &runner.state().objects[&spell];
        (card.owner, card.card_id)
    };
    apply(
        runner.state_mut(),
        caster,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("the spell is cast");
}

/// The legal objects for the target slot now being filled.
fn offered(runner: &GameRunner) -> Vec<ObjectId> {
    let (WaitingFor::TargetSelection { selection, .. }
    | WaitingFor::TriggerTargetSelection { selection, .. }) = &runner.state().waiting_for
    else {
        panic!(
            "expected a target prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    let mut ids: Vec<ObjectId> = selection
        .current_legal_targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => *id,
            other => panic!("only objects are legal here, got {other:?}"),
        })
        .collect();
    ids.sort();
    ids
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

fn choose(runner: &mut GameRunner, target: ObjectId) {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the target is legal");
}

/// A lone legal target is chosen without a prompt.
fn choose_if_asked(runner: &mut GameRunner, only: ObjectId) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        assert_eq!(offered(runner), vec![only]);
        choose(runner, only);
    }
}

/// Pass for the holding team until the stack is empty or a target is asked for.
fn settle(runner: &mut GameRunner) {
    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                return;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("the stack did not settle");
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// The second target may be a teammate's creature, never your own, and the fight
/// or damage reaches it.
#[test]
fn fight_and_bite_spells_reach_a_teammates_creature() {
    for (name, instant, oracle, fights) in [
        ("Smell Fear", false, SMELL_FEAR, true),
        ("Stump Stomp", false, STUMP_STOMP, false),
        ("Aggressive Instinct", false, AGGRESSIVE_INSTINCT, false),
        ("Titanic Brawl", true, TITANIC_BRAWL, true),
        ("Joust", false, JOUST, true),
        // P0 is the starting player, so there is no counter and the power stays 2.
        ("Sylvan Smite", true, SYLVAN_SMITE, false),
    ] {
        let mut t = table();
        let spell =
            t.sc.add_spell_to_hand_from_oracle(P0, name, instant, oracle)
                .id();
        let mut runner = t.sc.build();
        cast(&mut runner, spell);
        assert_eq!(offered(&runner), vec![t.mine], "{name}: your creature");
        choose(&mut runner, t.mine);
        assert_eq!(
            offered(&runner),
            sorted(vec![t.teammates, t.theirs[0], t.theirs[1]]),
            "{name}: every creature you don't control"
        );
        choose(&mut runner, t.teammates);
        settle(&mut runner);
        assert_eq!(damage(&runner, t.teammates), 2, "{name}");
        assert_eq!(
            damage(&runner, t.mine),
            if fights { 3 } else { 0 },
            "{name}"
        );
    }
}

/// Peel from Reality, Aether Tradewinds and Boom: the same pair of targets on a
/// zone change.
#[test]
fn paired_targets_reach_a_teammates_permanent() {
    for (name, oracle, lands, end) in [
        ("Peel from Reality", PEEL_FROM_REALITY, false, Zone::Hand),
        ("Aether Tradewinds", AETHER_TRADEWINDS, false, Zone::Hand),
        ("Boom", BOOM, true, Zone::Graveyard),
    ] {
        let mut t = table();
        let (mine, teammates, theirs) = if lands {
            let [mine, teammates, p2s, p3s] =
                [P0, P1, P2, P3].map(|player| t.sc.add_basic_land(player, ManaColor::Green));
            (mine, teammates, [p2s, p3s])
        } else {
            (t.mine, t.teammates, t.theirs)
        };
        let spell =
            t.sc.add_spell_to_hand_from_oracle(P0, name, !lands, oracle)
                .id();
        let mut runner = t.sc.build();
        cast(&mut runner, spell);
        assert_eq!(offered(&runner), vec![mine], "{name}: yours");
        choose(&mut runner, mine);
        assert_eq!(
            offered(&runner),
            sorted(vec![teammates, theirs[0], theirs[1]]),
            "{name}: everything you don't control"
        );
        choose(&mut runner, teammates);
        settle(&mut runner);
        for id in [mine, teammates] {
            assert_eq!(runner.state().objects[&id].zone, end, "{name}");
        }
    }
}

/// CR 102.3: the narrower printed phrase still leaves the teammate out.
#[test]
fn an_opponent_controls_leaves_the_teammate_out() {
    let mut t = table();
    let spell =
        t.sc.add_spell_to_hand_from_oracle(P0, "Rocky Rebuke", true, ROCKY_REBUKE)
            .id();
    let mut runner = t.sc.build();
    cast(&mut runner, spell);
    choose(&mut runner, t.mine);
    assert_eq!(offered(&runner), sorted(t.theirs.to_vec()));
}

/// Control decides, not ownership: your creature under the teammate's control is one
/// you don't control, and theirs under your control is not.
#[test]
fn control_decides_and_not_ownership() {
    let mut t = table();
    let borrowed =
        t.sc.add_creature(P1, "Borrowed", 4, 9)
            .controlled_by(P0)
            .id();
    let lent = t.sc.add_creature(P0, "Lent", 5, 9).controlled_by(P1).id();
    let spell =
        t.sc.add_spell_to_hand_from_oracle(P0, "Stump Stomp", false, STUMP_STOMP)
            .id();
    let mut runner = t.sc.build();
    cast(&mut runner, spell);
    assert_eq!(offered(&runner), sorted(vec![t.mine, borrowed]));
    choose(&mut runner, borrowed);
    assert_eq!(
        offered(&runner),
        sorted(vec![t.teammates, t.theirs[0], t.theirs[1], lent])
    );
    choose(&mut runner, lent);
    settle(&mut runner);
    assert_eq!(damage(&runner, lent), 4);
}

/// CR 608.2b: the target is checked again on resolution. An opponent's creature that the
/// teammate took over in response is still one you don't control; one you took over isn't.
#[test]
fn a_target_that_changes_control_in_response_is_checked_again() {
    for (thief, dealt) in [(P1, 2), (P0, 0)] {
        let mut t = table();
        let stomp =
            t.sc.add_spell_to_hand_from_oracle(P0, "Stump Stomp", false, STUMP_STOMP)
                .id();
        let ray =
            t.sc.add_spell_to_hand_from_oracle(thief, "Ray of Command", true, RAY_OF_COMMAND)
                .id();
        let mut runner = t.sc.build();
        cast(&mut runner, stomp);
        choose(&mut runner, t.mine);
        choose(&mut runner, t.theirs[0]);
        cast(&mut runner, ray);
        choose(&mut runner, t.theirs[0]);
        settle(&mut runner);
        assert_eq!(runner.state().objects[&t.theirs[0]].controller, thief);
        assert_eq!(
            damage(&runner, t.theirs[0]),
            dealt,
            "taken over by {thief:?}"
        );
    }
}

/// CR 701.14b: no fight happens once Thorn Mammoth has left, and the teammate's creature,
/// a legal target all along, is unhurt.
#[test]
fn a_fight_whose_source_left_hurts_nobody() {
    let mut t = table();
    let mammoth =
        t.sc.add_creature_to_hand_from_oracle(P0, "Thorn Mammoth", 6, 6, THORN_MAMMOTH)
            .id();
    let murder =
        t.sc.add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
    let mut runner = t.sc.build();
    cast(&mut runner, mammoth);
    settle(&mut runner);
    choose(&mut runner, t.teammates);
    cast(&mut runner, murder);
    choose(&mut runner, mammoth);
    settle(&mut runner);
    assert_eq!(runner.state().objects[&mammoth].zone, Zone::Graveyard);
    assert_eq!(damage(&runner, t.teammates), 0);
}

/// Nimble Obstructionist reaches a teammate's ability on the stack but not your own, both
/// when the target is chosen and when it is checked again (CR 608.2b).
#[test]
fn nimble_obstructionist_counters_a_teammates_ability() {
    let mut t = table();
    let pingers = [P0, P1].map(|player| {
        t.sc.add_creature_from_oracle(player, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
            .id()
    });
    let obstructionist = t
        .sc
        .add_creature_to_hand_from_oracle(P0, "Nimble Obstructionist", 3, 1, NIMBLE_OBSTRUCTIONIST)
        .id();
    t.sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
    );
    t.sc.with_library_top(P0, &["Forest"]);
    let mut runner = t.sc.build();
    let activate = |runner: &mut GameRunner, player, source_id| {
        apply(
            runner.state_mut(),
            player,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("the ability is activated");
    };
    for (player, pinger, victim) in [(P0, pingers[0], t.theirs[0]), (P1, pingers[1], t.theirs[1])] {
        activate(&mut runner, player, pinger);
        apply(
            runner.state_mut(),
            player,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(victim)),
            },
        )
        .expect("the pinger's target is legal");
    }
    let teammates_ability = runner.state().stack.back().expect("the ability").id;
    activate(&mut runner, P0, obstructionist);
    choose_if_asked(&mut runner, teammates_ability);
    settle(&mut runner);
    assert_eq!(damage(&runner, t.theirs[0]), 1);
    assert_eq!(damage(&runner, t.theirs[1]), 0);
}

/// Warbriar Blessing and Thorn Mammoth: the same phrase on a triggered ability.
#[test]
fn fight_triggers_reach_a_teammates_creature() {
    let mut t = table();
    let aura = aura_in_hand(&mut t.sc, "Warbriar Blessing", WARBRIAR_BLESSING);
    let mut runner = t.sc.build();
    cast(&mut runner, aura);
    choose_if_asked(&mut runner, t.mine);
    settle(&mut runner);
    assert_eq!(
        offered(&runner),
        sorted(vec![t.teammates, t.theirs[0], t.theirs[1]])
    );
    choose(&mut runner, t.teammates);
    settle(&mut runner);
    assert_eq!(damage(&runner, t.teammates), 2);
    assert_eq!(damage(&runner, t.mine), 3);

    let mut t = table();
    let mammoth =
        t.sc.add_creature_to_hand_from_oracle(P0, "Thorn Mammoth", 6, 6, THORN_MAMMOTH)
            .id();
    let mut runner = t.sc.build();
    cast(&mut runner, mammoth);
    settle(&mut runner);
    assert_eq!(
        offered(&runner),
        sorted(vec![t.teammates, t.theirs[0], t.theirs[1]])
    );
    choose(&mut runner, t.teammates);
    settle(&mut runner);
    assert_eq!(damage(&runner, t.teammates), 6);
    assert_eq!(damage(&runner, mammoth), 3);
}

/// Slinza, the Spiked Stampede: the same phrase on the reflexive trigger of a
/// payment (CR 603.12).
#[test]
fn slinza_reflexive_fight_reaches_a_teammates_creature() {
    let mut t = table();
    let slinza =
        t.sc.add_creature_to_hand_from_oracle(P0, "Slinza, the Spiked Stampede", 5, 5, SLINZA)
            .id();
    t.sc.with_mana_pool(
        P0,
        [ManaType::Red, ManaType::Green]
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let mut runner = t.sc.build();
    cast(&mut runner, slinza);
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        runner.pass_holding_team().expect("the holding team passes");
    }
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 pays");
    settle(&mut runner);
    assert_eq!(
        offered(&runner),
        sorted(vec![t.teammates, t.theirs[0], t.theirs[1]])
    );
    choose(&mut runner, t.teammates);
    settle(&mut runner);
    assert_eq!(damage(&runner, t.teammates), 5);
    assert_eq!(damage(&runner, slinza), 3);
}

/// Plague Wind: an untargeted set takes in the teammate's creature too.
#[test]
fn plague_wind_destroys_everyone_elses_creatures() {
    let mut t = table();
    let spell =
        t.sc.add_spell_to_hand_from_oracle(P0, "Plague Wind", false, PLAGUE_WIND)
            .id();
    let mut runner = t.sc.build();
    cast(&mut runner, spell);
    settle(&mut runner);
    let zone = |id: ObjectId| runner.state().objects[&id].zone;
    assert_eq!(zone(t.mine), Zone::Battlefield);
    for id in [t.teammates, t.theirs[0], t.theirs[1]] {
        assert_eq!(zone(id), Zone::Graveyard);
    }
}

/// Grave Betrayal: "dies" looks back at who controlled the creature (CR 603.10a).
#[test]
fn grave_betrayal_watches_creatures_you_dont_control() {
    for (owner, controller, triggers) in [
        (P0, P0, false),
        (P1, P1, true),
        (P2, P2, true),
        (P0, P1, true),
        (P1, P0, false),
    ] {
        let mut t = table();
        t.sc.add_enchantment_from_oracle(P0, "Grave Betrayal", GRAVE_BETRAYAL);
        let spell =
            t.sc.add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
                .id();
        let victim =
            t.sc.add_creature(owner, "Bear", 2, 2)
                .controlled_by(controller)
                .id();
        let mut runner = t.sc.build();
        cast(&mut runner, spell);
        choose(&mut runner, victim);
        settle(&mut runner);
        assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().delayed_triggers.len(),
            usize::from(triggers),
            "{owner:?}'s creature died under {controller:?}'s control"
        );
    }
}

/// Counterflux: a teammate's spell on the stack is one you don't control, your
/// own is not.
#[test]
fn counterflux_targets_a_teammates_spell() {
    let mut t = table();
    let bolts = [P0, P1].map(|player| {
        t.sc.add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
            .id()
    });
    let flux =
        t.sc.add_spell_to_hand_from_oracle(P0, "Counterflux", true, COUNTERFLUX)
            .id();
    let mut runner = t.sc.build();
    for bolt in bolts {
        cast(&mut runner, bolt);
        choose(&mut runner, t.theirs[0]);
    }
    cast(&mut runner, flux);
    choose_if_asked(&mut runner, bolts[1]);
    settle(&mut runner);
    assert_eq!(
        damage(&runner, t.theirs[0]),
        3,
        "only the teammate's Lightning Bolt was countered"
    );
}

/// CR 702.96b: overloaded, Counterflux has no target and counters every spell but yours.
#[test]
fn overloaded_counterflux_counters_every_spell_you_dont_control() {
    let mut t = table();
    let [my_bolt, teammates_bolt, p2s_bolt] = [P0, P1, P2].map(|player| {
        t.sc.add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
            .id()
    });
    let flux =
        t.sc.add_spell_to_hand(P0, "Counterflux", true)
            .from_oracle_text_with_keywords(&["Overload"], COUNTERFLUX)
            .with_mana_cost(ManaCost::zero())
            .id();
    let overload = [ManaType::Blue, ManaType::Blue, ManaType::Red, ManaType::Red]
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]));
    t.sc.with_mana_pool(P0, overload.to_vec());
    let mut runner = t.sc.build();
    for (bolt, victim) in [(my_bolt, t.theirs[0]), (teammates_bolt, t.theirs[1])] {
        cast(&mut runner, bolt);
        choose(&mut runner, victim);
    }
    runner.pass_holding_team().expect("P0's team passes");
    cast(&mut runner, p2s_bolt);
    choose(&mut runner, t.mine);
    runner.pass_holding_team().expect("P2's team passes");
    cast(&mut runner, flux);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::AlternativeCastChoice { .. }
    ));
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .expect("the overload cost is paid");
    settle(&mut runner);
    assert_eq!(runner.state().objects[&flux].zone, Zone::Graveyard);
    assert_eq!(damage(&runner, t.theirs[0]), 3, "your own resolves");
    assert_eq!(
        damage(&runner, t.theirs[1]),
        0,
        "the teammate's is countered"
    );
    assert_eq!(damage(&runner, t.mine), 0, "the opponent's is countered");
}

/// CR 608.2h: Energy Field judges a source that left by who last controlled it. You did,
/// so its damage isn't prevented, though the card is in its owner P2's graveyard.
#[test]
fn energy_field_reads_the_last_controller_of_a_dead_source() {
    let mut t = table();
    t.sc.add_enchantment_from_oracle(P0, "Energy Field", ENERGY_FIELD);
    let pinger =
        t.sc.add_creature_from_oracle(P2, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
            .controlled_by(P0)
            .id();
    let murder =
        t.sc.add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
    let mut runner = t.sc.build();
    let before = engine::game::players::team_life_total(runner.state(), P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: pinger,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability is activated");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("you are a legal target");
    cast(&mut runner, murder);
    choose(&mut runner, pinger);
    settle(&mut runner);
    assert_eq!(runner.state().objects[&pinger].zone, Zone::Graveyard);
    assert_eq!(
        engine::game::players::team_life_total(runner.state(), P0),
        before - 1
    );
}

/// Energy Field prevents a teammate's damage to you as well, not your own.
#[test]
fn energy_field_prevents_a_teammates_damage() {
    for (caster, lost) in [(P0, 3), (P1, 0), (P2, 0)] {
        let mut t = table();
        t.sc.add_enchantment_from_oracle(P0, "Energy Field", ENERGY_FIELD);
        let bolt =
            t.sc.add_spell_to_hand_from_oracle(caster, "Lightning Bolt", true, LIGHTNING_BOLT)
                .id();
        let murder =
            t.sc.add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
                .id();
        let mut runner = t.sc.build();
        let before = engine::game::players::team_life_total(runner.state(), P0);
        if caster == P2 {
            // The other team gets priority to respond to a spell.
            cast(&mut runner, murder);
            choose(&mut runner, t.theirs[1]);
            runner.pass_holding_team().expect("P0's team passes");
        }
        cast(&mut runner, bolt);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("P0 is a legal target");
        settle(&mut runner);
        assert_eq!(
            before - engine::game::players::team_life_total(runner.state(), P0),
            lost,
            "{caster:?}'s Lightning Bolt"
        );
    }
}

/// CR 303.4a: "Enchant creature you don't control" limits what the Aura can target.
#[test]
fn auras_enchant_a_creature_you_dont_control() {
    for (name, oracle) in [
        ("Captured by the Consulate", CAPTURED_BY_THE_CONSULATE),
        ("Seatower Imprisonment", SEATOWER_IMPRISONMENT),
    ] {
        let mut t = table();
        let aura = aura_in_hand(&mut t.sc, name, oracle);
        let mut runner = t.sc.build();
        cast(&mut runner, aura);
        assert_eq!(
            offered(&runner),
            sorted(vec![t.teammates, t.theirs[0], t.theirs[1]]),
            "{name}"
        );
        choose(&mut runner, t.teammates);
        settle(&mut runner);
        assert_eq!(
            runner.state().objects[&aura].zone,
            Zone::Battlefield,
            "{name} stays attached to the teammate's creature"
        );
    }
}
