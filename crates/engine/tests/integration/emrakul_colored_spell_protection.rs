//! CR 702.16a + CR 702.16b + CR 112.1: "protection from [...] spells" (Emrakul,
//! the Aeons Torn; Devoted Caretaker) stops spells with the quality, and
//! abilities of a source that was such a spell, but nothing done by permanents.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::targeting::find_legal_targets;
use engine::types::ability::{TargetFilter, TargetRef, TypedFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const EMRAKUL: &str = "Emrakul, the Aeons Torn";
const EMRAKUL_ORACLE: &str = "This spell can't be countered.\nWhen you cast this spell, take an extra turn after this one.\nFlying, protection from spells that are one or more colors, annihilator 6\nWhen Emrakul is put into a graveyard from anywhere, its owner shuffles their graveyard into their library.";
const EMRAKUL_KEYWORDS: [&str; 3] = ["Flying", "Protection", "Annihilator"];
const DOOM_BLADE: &str = "Destroy target nonblack creature.";
const ANNIHILATION: &str = "Exile target nonland permanent. Its controller draws a card.";
const TERMINATE: &str = "Destroy target creature. It can't be regenerated.";
const PACIFISM: &str = "Enchant creature\nEnchanted creature can't attack or block.";
const OPEN_THE_VAULTS: &str = "Return all artifact and enchantment cards from all graveyards to the battlefield under their owners' control. (Auras with nothing to enchant remain in graveyards.)";
const BANISHING_LIGHT: &str = "When this enchantment enters, exile target nonland permanent an opponent controls until this enchantment leaves the battlefield.";
const PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const CARETAKER: &str = "{W}, {T}: Target permanent you control gains protection from instant spells and from sorcery spells until end of turn.";
const PYROCLASM: &str = "Pyroclasm deals 2 damage to each creature.";
const KOZILEKS_RETURN: &str = "Devoid (This card has no color.)\nKozilek's Return deals 2 damage to each creature.\nWhenever you cast a creature spell with mana value 7 or greater, you may exile this card from your graveyard. If you do, Kozilek's Return deals 5 damage to each creature.";
const BEAST: &str = "When you cast this spell, gain control of target creature until end of turn. Untap it. It gains menace and haste until end of turn.\nThe Beast enters tapped with six stun counters on it. (If it would become untapped, remove a stun counter from it instead.)\nWhenever a creature deals combat damage to its owner, untap The Beast and draw a card.";
const FAEBLOOM_TRICK: &str = "Create two 1/1 blue Faerie creature tokens with flying. When you do, tap target creature an opponent controls.";
const COUNTERSPELL: &str = "Counter target spell.";
const MINDBREAK_TRAP: &str = "If an opponent cast three or more spells this turn, you may pay {0} rather than pay this spell's mana cost.\nExile any number of target spells.";
const ELVISH_PIPER: &str =
    "{G}, {T}: You may put a creature card from your hand onto the battlefield.";
const MIND_ROT: &str = "Target player discards two cards.";
const DIABOLIC_EDICT: &str = "Target player sacrifices a creature of their choice.";
const GEMRAZER: &str = "Mutate {1}{G}{G} (If you cast this spell for its mutate cost, put it over or under target non-Human creature you own. They mutate into the creature on top plus all abilities from under it.)\nReach, trample\nWhenever this creature mutates, destroy target artifact or enchantment an opponent controls.";

fn emrakul(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, EMRAKUL, 15, 15)
        .from_oracle_text_with_keywords(&EMRAKUL_KEYWORDS, EMRAKUL_ORACLE)
        .id()
}

fn emrakul_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, EMRAKUL, 15, 15)
        .from_oracle_text_with_keywords(&EMRAKUL_KEYWORDS, EMRAKUL_ORACLE)
        .with_mana_cost(parse_mtgjson_mana_cost("{15}"))
        .id()
}

fn spell(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    instant: bool,
    oracle: &str,
    cost: &str,
    colors: &[ManaColor],
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, instant, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .with_color(colors.to_vec())
        .id()
}

fn doom_blade(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P1,
        "Doom Blade",
        true,
        DOOM_BLADE,
        "{1}{B}",
        &[ManaColor::Black],
    )
}

fn annihilation(scenario: &mut GameScenario) -> ObjectId {
    spell(
        scenario,
        P1,
        "Introduction to Annihilation",
        false,
        ANNIHILATION,
        "{5}",
        &[],
    )
}

/// Give `player` priority in their own main phase with plenty of mana.
fn fund(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
    for mana in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ] {
        for _ in 0..20 {
            state
                .add_mana_to_pool(player, ManaUnit::new(mana, ObjectId(0), false, vec![]))
                .unwrap();
        }
    }
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::default(),
    }
}

/// The legal targets of the prompt the engine is waiting on.
fn prompted_targets(runner: &GameRunner) -> Vec<TargetRef> {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. }
        | WaitingFor::TriggerTargetSelection { target_slots, .. } => {
            target_slots[0].legal_targets.clone()
        }
        other => panic!("expected a target prompt, got {other:?}"),
    }
}

/// The targets offered when `player` announces `spell`, on a copy of the game.
fn offered(runner: &GameRunner, player: PlayerId, spell: ObjectId) -> Vec<TargetRef> {
    let mut probe = GameRunner::from_state(runner.state().clone());
    fund(&mut probe, player);
    let action = cast_action(&probe, spell);
    probe.act(action).expect("the spell must be castable");
    prompted_targets(&probe)
}

fn cast(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, targets: &[ObjectId]) {
    fund(runner, player);
    runner.cast(spell).target_objects(targets).resolve();
}

fn castable(runner: &GameRunner, spell: ObjectId) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell))
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

#[test]
fn colored_spells_cannot_target_but_colorless_spells_can() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = emrakul(&mut scenario, P0);
    let other = scenario.add_vanilla(P0, 2, 2);
    let third = scenario.add_vanilla(P0, 2, 2);
    let blade = doom_blade(&mut scenario);
    let terminate = spell(
        &mut scenario,
        P1,
        "Terminate",
        true,
        TERMINATE,
        "{B}{R}",
        &[ManaColor::Black, ManaColor::Red],
    );
    let colorless = annihilation(&mut scenario);
    let runner = scenario.build();

    for colored in [blade, terminate] {
        let targets = offered(&runner, P1, colored);
        assert!(targets.contains(&TargetRef::Object(other)));
        assert!(targets.contains(&TargetRef::Object(third)));
        assert!(!targets.contains(&TargetRef::Object(emrakul)));
    }
    assert!(offered(&runner, P1, colorless).contains(&TargetRef::Object(emrakul)));
}

#[test]
fn a_colored_spell_with_only_emrakul_to_target_is_not_offered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    emrakul(&mut scenario, P0);
    let blade = doom_blade(&mut scenario);
    let colorless = annihilation(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P1);

    assert!(
        castable(&runner, colorless),
        "reach guard: offers are listed"
    );
    assert!(!castable(&runner, blade));
}

#[test]
fn permanents_abilities_can_target_emrakul() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = emrakul(&mut scenario, P0);
    let other = scenario.add_vanilla(P0, 2, 2);
    let pyromancer = scenario
        .add_creature(P1, "Prodigal Pyromancer", 1, 1)
        .with_color(vec![ManaColor::Red])
        .from_oracle_text(PYROMANCER)
        .id();
    let light = scenario
        .add_enchantment_to_hand_from_oracle(P1, "Banishing Light", BANISHING_LIGHT)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .with_color(vec![ManaColor::White])
        .id();
    let mut runner = scenario.build();
    fund(&mut runner, P1);
    runner
        .activate(pyromancer, 0)
        .target_object(emrakul)
        .resolve();

    fund(&mut runner, P1);
    let action = cast_action(&runner, light);
    runner.act(action).expect("cast Banishing Light");
    runner.advance_until_stack_empty();
    let targets = prompted_targets(&runner);
    assert!(targets.contains(&TargetRef::Object(other)));
    assert!(targets.contains(&TargetRef::Object(emrakul)));
}

/// Ruling: colored Auras can't target Emrakul but can be put onto the
/// battlefield enchanting it.
#[test]
fn a_colored_aura_cannot_target_but_can_be_put_onto_emrakul() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = emrakul(&mut scenario, P0);
    let other = scenario.add_vanilla(P0, 2, 2);
    let third = scenario.add_vanilla(P0, 2, 2);
    let pacifism = scenario
        .add_enchantment_to_hand_from_oracle(P1, "Pacifism", PACIFISM)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], PACIFISM)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .with_color(vec![ManaColor::White])
        .id();
    let vaults = spell(
        &mut scenario,
        P1,
        "Open the Vaults",
        false,
        OPEN_THE_VAULTS,
        "{4}{W}{W}",
        &[ManaColor::White],
    );
    let runner = scenario.build();

    let targets = offered(&runner, P1, pacifism);
    assert!(targets.contains(&TargetRef::Object(other)));
    assert!(targets.contains(&TargetRef::Object(third)));
    assert!(!targets.contains(&TargetRef::Object(emrakul)));

    let mut state = runner.state().clone();
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(&mut state, pacifism, Zone::Graveyard, &mut events);
    // Leave Emrakul as the only creature the returning Aura can enchant.
    for gone in [other, third] {
        engine::game::zones::move_to_zone(&mut state, gone, Zone::Exile, &mut events);
    }
    let mut runner = GameRunner::from_state(state);
    cast(&mut runner, P1, vaults, &[]);
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, pacifism), Zone::Battlefield);
    assert!(runner.state().objects[&emrakul]
        .attachments
        .contains(&pacifism));
}

#[test]
fn colored_spell_damage_is_prevented_and_colorless_is_dealt() {
    for (oracle, name, colors, expected) in [
        (PYROCLASM, "Pyroclasm", vec![ManaColor::Red], 0),
        (KOZILEKS_RETURN, "Kozilek's Return", vec![], 2),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let emrakul = emrakul(&mut scenario, P0);
        let other = scenario.add_vanilla(P0, 2, 2);
        let sweeper = spell(&mut scenario, P1, name, false, oracle, "{1}{R}", &colors);
        let mut runner = scenario.build();
        cast(&mut runner, P1, sweeper, &[]);

        assert_eq!(zone(&runner, other), Zone::Graveyard, "{name} resolved");
        assert_eq!(
            runner.state().objects[&emrakul].damage_marked(Reader::Outside),
            expected,
            "{name}"
        );
    }
}

/// CR 702.16b + CR 702.16e: Devoted Caretaker's grant.
#[test]
fn caretaker_stops_instant_and_sorcery_spells_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let caretaker = scenario
        .add_creature(P0, "Devoted Caretaker", 1, 2)
        .with_color(vec![ManaColor::White])
        .from_oracle_text(CARETAKER)
        .id();
    let host = scenario.add_vanilla(P0, 4, 4);
    let other = scenario.add_vanilla(P0, 2, 2);
    let pyromancer = scenario
        .add_creature(P1, "Prodigal Pyromancer", 1, 1)
        .from_oracle_text(PYROMANCER)
        .id();
    let blade = doom_blade(&mut scenario);
    let sorcery = annihilation(&mut scenario);
    let pyroclasm = spell(
        &mut scenario,
        P1,
        "Pyroclasm",
        false,
        PYROCLASM,
        "{1}{R}",
        &[ManaColor::Red],
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0);
    runner.activate(caretaker, 0).target_object(host).resolve();

    for stopped in [blade, sorcery] {
        let targets = offered(&runner, P1, stopped);
        assert!(targets.contains(&TargetRef::Object(other)));
        assert!(!targets.contains(&TargetRef::Object(host)));
    }
    fund(&mut runner, P1);
    runner.activate(pyromancer, 0).target_object(host).resolve();
    assert_eq!(
        runner.state().objects[&host].damage_marked(Reader::Outside),
        1
    );

    cast(&mut runner, P1, pyroclasm, &[]);
    assert_eq!(zone(&runner, other), Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&host].damage_marked(Reader::Outside),
        1
    );
}

fn beast_setup() -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = emrakul(&mut scenario, P1);
    let victim = scenario.add_vanilla(P1, 2, 2);
    let third = scenario.add_vanilla(P1, 2, 2);
    let beast = scenario
        .add_creature_to_hand(P0, "The Beast, Deathless Prince", 6, 6)
        .from_oracle_text(BEAST)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{R}"))
        .with_color(vec![ManaColor::Black, ManaColor::Red])
        .id();
    let counter = spell(
        &mut scenario,
        P0,
        "Counterspell",
        true,
        COUNTERSPELL,
        "{U}{U}",
        &[ManaColor::Blue],
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0);
    let action = cast_action(&runner, beast);
    runner.act(action).expect("cast The Beast");
    (runner, emrakul, victim, beast, counter, third)
}

/// CR 702.16b + CR 608.2b + CR 608.2h: a colored card's cast trigger still has
/// a colored spell as its source after that spell was countered, or after it
/// became a permanent.
#[test]
fn a_colored_cast_trigger_stays_a_spell_source_after_the_spell_left_the_stack() {
    for (protected, becomes_permanent) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let (mut runner, emrakul, victim, beast, counter, _) = beast_setup();
        let targets = prompted_targets(&runner);
        assert!(targets.contains(&TargetRef::Object(victim)));
        assert!(!targets.contains(&TargetRef::Object(emrakul)));
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(victim)],
            })
            .expect("target the victim");
        if becomes_permanent {
            // The cast trigger is still on the stack above the spell, so move
            // the spell to the battlefield directly.
            let mut events = Vec::new();
            engine::game::zones::move_to_zone(
                runner.state_mut(),
                beast,
                Zone::Battlefield,
                &mut events,
            );
            assert_eq!(zone(&runner, beast), Zone::Battlefield);
            // The permanent itself is no spell.
            let targets = find_legal_targets(
                runner.state(),
                &TargetFilter::Typed(TypedFilter::creature()),
                P0,
                beast,
            );
            assert!(targets.contains(&TargetRef::Object(emrakul)));
        } else {
            runner.cast(counter).target_object(beast).commit();
            runner.resolve_top();
            assert_eq!(zone(&runner, beast), Zone::Graveyard);
        }
        if protected {
            let quality = runner.state().objects[&emrakul]
                .keywords
                .iter()
                .find(|keyword| matches!(keyword, Keyword::Protection(ProtectionTarget::Filter(_))))
                .cloned()
                .expect("Emrakul's typed protection");
            let state = runner.state_mut();
            let object = state.objects.get_mut(&victim).unwrap();
            object.keywords.push(quality.clone());
            object.base_keywords = object.keywords.clone();
        }
        runner.advance_until_stack_empty();

        let controller = runner.state().objects[&victim].controller;
        assert_eq!(controller, if protected { P1 } else { P0 });
    }
}

/// CR 702.140a + CR 702.16b: a colored mutating creature spell can't target
/// Emrakul, so with no other non-Human creature mutate isn't offered.
#[test]
fn a_colored_mutate_spell_is_not_offered_emrakul_as_its_target() {
    for other_target in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        emrakul(&mut scenario, P0);
        if other_target {
            scenario.add_vanilla(P0, 2, 2);
        }
        let gemrazer = scenario
            .add_creature_to_hand(P0, "Gemrazer", 4, 4)
            .from_oracle_text_with_keywords(&["Mutate", "Reach", "Trample"], GEMRAZER)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}"))
            .with_color(vec![ManaColor::Green])
            .id();
        let mut runner = scenario.build();
        fund(&mut runner, P0);
        let action = cast_action(&runner, gemrazer);
        runner.act(action).expect("cast Gemrazer");

        assert_eq!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::AlternativeCastChoice { .. }
            ),
            other_target,
            "{:?}",
            runner.state().waiting_for
        );
    }
}

/// CR 603.12 + CR 608.2h: a reflexive trigger of a colored instant targets
/// after the spell has resolved.
#[test]
fn a_reflexive_trigger_of_a_resolved_colored_spell_cannot_target_emrakul() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = emrakul(&mut scenario, P1);
    let other = scenario.add_vanilla(P1, 2, 2);
    let third = scenario.add_vanilla(P1, 2, 2);
    let trick = spell(
        &mut scenario,
        P0,
        "Faebloom Trick",
        true,
        FAEBLOOM_TRICK,
        "{2}{U}",
        &[ManaColor::Blue],
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0);
    let action = cast_action(&runner, trick);
    runner.act(action).expect("cast Faebloom Trick");
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, trick), Zone::Graveyard);
    let targets = prompted_targets(&runner);
    assert!(targets.contains(&TargetRef::Object(other)));
    assert!(targets.contains(&TargetRef::Object(third)));
    assert!(!targets.contains(&TargetRef::Object(emrakul)));
}

/// CR 702.16b doesn't stop countering; the spell can't be countered anyway.
#[test]
fn emrakul_spell_survives_a_counter_and_gives_an_extra_turn_even_if_exiled() {
    for (name, oracle, expected) in [
        ("Counterspell", COUNTERSPELL, Zone::Battlefield),
        ("Mindbreak Trap", MINDBREAK_TRAP, Zone::Exile),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let emrakul = emrakul_in_hand(&mut scenario, P0);
        let answer = spell(
            &mut scenario,
            P0,
            name,
            true,
            oracle,
            "{U}{U}",
            &[ManaColor::Blue],
        );
        let mut runner = scenario.build();
        fund(&mut runner, P0);
        let action = cast_action(&runner, emrakul);
        runner.act(action).expect("cast Emrakul");
        runner.cast(answer).target_object(emrakul).commit();
        runner.advance_until_stack_empty();

        assert_eq!(zone(&runner, emrakul), expected, "{name}");
        assert_eq!(runner.state().extra_turns.len(), 1, "{name}");
    }
}

#[test]
fn putting_emrakul_onto_the_battlefield_gives_no_extra_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let emrakul = emrakul_in_hand(&mut scenario, P0);
    let piper = scenario
        .add_creature(P0, "Elvish Piper", 1, 1)
        .from_oracle_text(ELVISH_PIPER)
        .id();
    let mut runner = scenario.build();
    fund(&mut runner, P0);
    runner.activate(piper, 0).accept_optional().resolve();
    if let WaitingFor::EffectZoneChoice { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::SelectCards {
                cards: vec![emrakul],
            })
            .expect("choose Emrakul");
    }
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, emrakul), Zone::Battlefield);
    assert!(runner.state().extra_turns.is_empty());
}

#[test]
fn annihilator_six_and_flying() {
    for (permanents, sacrificed) in [(8, 6), (2, 2)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let emrakul = emrakul(&mut scenario, P0);
        let fodder: Vec<_> = (0..permanents)
            .map(|_| scenario.add_vanilla(P1, 1, 1))
            .collect();
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(emrakul, AttackTarget::Player(P1))])
            .expect("attack with Emrakul");
        runner.advance_until_stack_empty();
        if let WaitingFor::EffectZoneChoice { cards, count, .. } = &runner.state().waiting_for {
            let chosen = cards.iter().take(*count).copied().collect();
            runner
                .act(GameAction::SelectCards { cards: chosen })
                .expect("sacrifice");
        }
        runner.advance_until_stack_empty();

        let gone = fodder
            .iter()
            .filter(|&&id| zone(&runner, id) == Zone::Graveyard)
            .count();
        assert_eq!(gone, sacrificed);
        if let Some(&survivor) = fodder
            .iter()
            .find(|&&id| zone(&runner, id) == Zone::Battlefield)
        {
            runner.pass_both_players();
            assert!(runner.declare_blockers(&[(survivor, emrakul)]).is_err());
        }
    }
}

/// CR 108.3 + CR 701.24: the owner's graveyard is shuffled away, from the
/// battlefield (even under another player's control) and from the hand.
#[test]
fn going_to_the_graveyard_shuffles_the_owners_graveyard() {
    for from_hand in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let emrakul = if from_hand {
            emrakul_in_hand(&mut scenario, P0)
        } else {
            scenario
                .add_creature(P0, EMRAKUL, 15, 15)
                .from_oracle_text_with_keywords(&EMRAKUL_KEYWORDS, EMRAKUL_ORACLE)
                .controlled_by(P1)
                .id()
        };
        let owners = scenario
            .add_creature_to_graveyard(P0, "Owner card", 1, 1)
            .id();
        let thiefs = scenario
            .add_creature_to_graveyard(P1, "Thief card", 1, 1)
            .id();
        let second = scenario
            .add_creature_to_hand(P0, "Second discard", 1, 1)
            .id();
        let (name, oracle) = if from_hand {
            ("Mind Rot", MIND_ROT)
        } else {
            ("Diabolic Edict", DIABOLIC_EDICT)
        };
        let answer = spell(
            &mut scenario,
            P0,
            name,
            false,
            oracle,
            "{1}{B}",
            &[ManaColor::Black],
        );
        let mut runner = scenario.build();
        fund(&mut runner, P0);
        let victim = if from_hand { P0 } else { P1 };
        runner.cast(answer).target_player(victim).resolve();
        runner.advance_until_stack_empty();

        assert_eq!(zone(&runner, emrakul), Zone::Library, "{name}");
        assert_eq!(zone(&runner, owners), Zone::Library, "{name}");
        assert_eq!(zone(&runner, thiefs), Zone::Graveyard, "{name}");
        let _ = second;
    }
}
