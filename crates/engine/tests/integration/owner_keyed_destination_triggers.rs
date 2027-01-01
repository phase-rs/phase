//! Real-card runtime tests for owner-keyed destination-zone triggers (CR 400.3, CR 108.2b, CR 110.1).

use crate::support::shared_card_db;
use engine::game::combat::{has_cant_be_blocked_static, AttackTarget};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    ControllerRef, Effect, EventOccurrence, FilterProp, OriginConstraint, QuantityExpr,
    TargetFilter, TargetRef, TriggerDefinition, TypeFilter, ZoneChangeClause,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use serde_json::Value;

// Verbatim Oracle text independently read from data/mtgjson/AtomicCards.json.
const BLOODCHIEF: &str = "At the beginning of each end step, if an opponent lost 2 or more life this turn, you may put a quest counter on this enchantment. (Damage causes loss of life.)\nWhenever a card is put into an opponent's graveyard from anywhere, if this enchantment has three or more quest counters on it, you may have that player lose 2 life. If you do, you gain 2 life.";
const MURDER: &str = "Destroy target creature.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";
const DISA: &str = "Whenever a Lhurgoyf permanent card is put into your graveyard from anywhere other than the battlefield, put it onto the battlefield.\nWhenever one or more creatures you control deal combat damage to a player, create a Tarmogoyf token.";
// Synthetic: C8 found no printed third-person union. Oglor supplies the union;
// Patron of the Nezumi supplies "that player" as the graveyard owner's anaphor.
const UNION_OWNER_OBSERVER: &str = "Whenever a creature card is put into a player's graveyard from the battlefield or a library, that player loses 1 life.";

fn trigger_instances(state: &GameState) -> usize {
    state
        .stack
        .iter()
        .filter(|entry| matches!(entry.kind, StackEntryKind::TriggeredAbility { .. }))
        .count()
        + state
            .pending_trigger_order
            .as_ref()
            .map(|order| {
                order
                    .groups
                    .iter()
                    .map(|group| group.triggers.len())
                    .sum::<usize>()
            })
            .unwrap_or(0)
        + state.deferred_triggers.len()
}

fn give_priority(runner: &mut GameRunner, caster: PlayerId) {
    for _ in 0..runner.state().players.len() {
        if runner.state().priority_player == caster {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("give the spell's owner priority");
    }
    assert_eq!(runner.state().priority_player, caster);
}

fn cast_until_resolved(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    give_priority(runner, runner.state().objects[&spell].owner);
    runner.cast(spell).target_objects(targets).commit();
    finish_spell(runner, spell);
}

fn cast_player_until_resolved(runner: &mut GameRunner, spell: ObjectId, player: PlayerId) {
    give_priority(runner, runner.state().objects[&spell].owner);
    runner.cast(spell).target_player(player).commit();
    finish_spell(runner, spell);
}

fn finish_spell(runner: &mut GameRunner, spell: ObjectId) {
    for _ in 0..16 {
        if !runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == spell)
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("spell did not resolve");
}

fn drain_to_optional_or_priority(runner: &mut GameRunner) {
    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).rev().collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order simultaneous triggers");
            }
            WaitingFor::OptionalEffectChoice { .. } => return,
            other => panic!("unexpected resolution prompt: {other:?}"),
        }
    }
    panic!("resolution did not settle");
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .unwrap()
        .life
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert_eq!(trigger_instances(runner.state()), 0);
    assert!(runner.state().pending_trigger.is_none());
    assert!(runner.state().resolution_stack.is_empty());
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().pending_resolution_completion.is_none());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana_type: ManaType, amount: u32) {
    let dummy = ObjectId(0);
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .unwrap()
        .mana_pool;
    for _ in 0..amount {
        pool.add(ManaUnit::new(mana_type, dummy, false, vec![]));
    }
}

fn drive_to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "expected DeclareBlockers, got {:?}",
        runner.state().waiting_for
    );
}

/// V9(c/d): the live-source positive guards the removed-source reference reading.
#[test]
fn v9_bloodchief_live_and_removed_source_use_three_quest_counters() {
    for remove_source in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let ascension = s
            .add_enchantment_from_oracle(P0, "Bloodchief Ascension", BLOODCHIEF)
            .id();
        s.with_counter(ascension, CounterType::Generic("quest".into()), 3);
        let victim = s.add_creature(P1, "Reference creature", 2, 2).id();
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let disenchant = s
            .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        let before = (life(&runner, P0), life(&runner, P1));
        cast_until_resolved(&mut runner, murder, &[victim]);
        assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        assert_eq!(
            trigger_instances(runner.state()),
            1,
            "one Bloodchief trigger"
        );
        if remove_source {
            cast_until_resolved(&mut runner, disenchant, &[ascension]);
            assert_eq!(runner.state().objects[&ascension].zone, Zone::Graveyard);
            assert_eq!(
                trigger_instances(runner.state()),
                1,
                "source removal adds no opponent-graveyard event"
            );
        }
        drain_to_optional_or_priority(&mut runner);
        // CR 603.4: the condition is checked again; CR 608.2h: a departed source uses LKI.
        // CR 113.7a: destroying the source does not remove its queued ability.
        let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
            panic!(
                "V9 remove_source={remove_source}: expected optional drain, got {:?}; life={:?}",
                runner.state().waiting_for,
                (life(&runner, P0), life(&runner, P1))
            );
        };
        assert_eq!(player, P0);
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accept drain");
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
            (2, -2),
            "remove_source={remove_source}"
        );
    }
}

/// V1s: head publication only; the independent pile-body defect is out of scope.
#[test]
fn v1s_triumph_owned_and_stolen_head_publication() {
    const TRIUMPH: &str = "Lifelink\nPraesidium Protectiva — When this creature is put into your graveyard from the battlefield, exile it and the top six cards of your library in a face-down pile. If you do, shuffle that pile and put it back on top of your library.\nMiracle {1}{W} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
    for controller in [P0, P1] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature(P0, "Triumph of Saint Katherine", 5, 5)
            .controlled_by(controller)
            .from_oracle_text_with_keywords(&["Lifelink", "Miracle"], TRIUMPH)
            .id();
        s.with_library_top(P0, &["A", "B", "C", "D", "E", "F", "G", "H"]);
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&source].owner,
                runner.state().objects[&source].controller
            ),
            (P0, controller)
        );
        cast_until_resolved(&mut runner, murder, &[source]);
        assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
        assert_eq!(
            trigger_instances(runner.state()),
            usize::from(controller == P0),
            "Triumph controller={controller:?}"
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        if controller == P1 {
            assert_settled(&runner);
        }
    }
}

/// V4k reference: the actual Brinefarer hand ability must conjure on an own draw.
#[test]
fn v4k_brinefarer_own_kithkin_draw_conjures_one_duplicate() {
    const BRINEFARER: &str = "Whenever a Kithkin card is put into your hand from your library, conjure a duplicate of that card into your hand.\nWhenever you attack, Kithkin creature cards in your hand perpetually get +1/+1.";
    for (drawer, kithkin) in [(P0, true), (P0, false), (P1, true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.add_creature_from_oracle(P0, "Kithkin Brinefarer", 3, 3, BRINEFARER);
        let original = s.add_card_to_library_top(drawer, "Textless draw card");
        let draw = s
            .add_spell_to_hand_from_oracle(drawer, "Reach Through Mists", true, "Draw a card.")
            .id();
        let mut runner = s.build();
        if kithkin {
            let obj = runner.state_mut().objects.get_mut(&original).unwrap();
            obj.card_types.subtypes.push("Kithkin".into());
            obj.base_card_types = obj.card_types.clone();
        }
        assert_settled(&runner);
        cast_until_resolved(&mut runner, draw, &[]);
        assert_eq!(
            (
                runner.state().objects[&original].zone,
                runner.state().objects[&original].owner
            ),
            (Zone::Hand, drawer)
        );
        let expected = usize::from(drawer == P0 && kithkin);
        assert_eq!(
            trigger_instances(runner.state()),
            expected,
            "drawer={drawer:?}, Kithkin={kithkin}"
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        let hand = &runner
            .state()
            .players
            .iter()
            .find(|p| p.id == drawer)
            .unwrap()
            .hand;
        assert!(hand.contains(&original));
        assert_eq!(
            hand.iter()
                .filter(|id| runner.state().objects[id].name == "Textless draw card")
                .count(),
            1 + expected
        );
        if drawer == P1 {
            assert!(runner
                .state()
                .players
                .iter()
                .find(|p| p.id == P0)
                .unwrap()
                .hand
                .is_empty());
        }
    }
}

/// V5: initial card qualification and sacrifice; the known residual count is not pinned.
#[test]
fn v5_energy_field_nontoken_positive_sacrifices_and_settles() {
    const ENERGY_FIELD: &str = "Prevent all damage that would be dealt to you by sources you don't control.\nWhen a card is put into your graveyard from anywhere, sacrifice this enchantment.";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let field = s
        .add_spell_to_hand_from_oracle(P0, "Energy Field", false, ENERGY_FIELD)
        .as_enchantment()
        .id();
    let victim = s.add_creature(P0, "Reference creature", 2, 2).id();
    let murder = s
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .id();
    let mut runner = s.build();
    runner.cast(field).resolve();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&field].zone, Zone::Battlefield);
    cast_until_resolved(&mut runner, murder, &[victim]);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(
        trigger_instances(runner.state()),
        1,
        "initial nontoken victim trigger"
    );
    for _ in 0..16 {
        if runner.state().objects[&field].zone == Zone::Graveyard {
            break;
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner
            .act(GameAction::PassPriority)
            .expect("resolve Field's sacrifice trigger");
    }
    assert_eq!(runner.state().objects[&field].zone, Zone::Graveyard);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
}

/// V5b positive: the typed-batched head must reach all three printed instructions.
#[test]
fn v5b_robot_domination_nontoken_death_draws_loses_life_and_adds_plan_counter() {
    const ROBOT: &str = "Whenever one or more creature cards are put into your graveyard from anywhere, you draw a card, lose 1 life, and put a plan counter on this enchantment.\nWhen the third plan counter is put on this enchantment, sacrifice it and create three 2/2 colorless Robot Villain artifact creature tokens.";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let robot = s
        .add_enchantment_from_oracle(P0, "Robot Domination", ROBOT)
        .id();
    let victim = s.add_creature(P0, "Reference creature", 2, 2).id();
    let drawn = s.add_card_to_library_top(P0, "Drawn reference card");
    let murder = s
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .id();
    let mut runner = s.build();
    assert_settled(&runner);
    let before = life(&runner, P0);
    assert!(runner.state().objects[&robot]
        .counters(Reader::Outside)
        .is_empty());
    cast_until_resolved(&mut runner, murder, &[victim]);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(
        trigger_instances(runner.state()),
        1,
        "one Robot Domination trigger"
    );
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    // CR 603.2c: the one qualifying event triggers one complete instruction chain.
    assert_eq!(life(&runner, P0) - before, -1);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert_eq!(
        runner.state().objects[&robot]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("plan".into()))
            .copied()
            .unwrap_or(0),
        1
    );
}

/// V5v positive: "that many" is one for a single printed creature card.
#[test]
fn v5v_voracious_brood_nontoken_death_adds_one_counter() {
    const BROOD: &str = "This creature enters with a +1/+1 counter on it for each creature card in your graveyard.\nWhenever one or more creature cards are put into your graveyard from anywhere, put that many +1/+1 counters on this creature.";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let brood = s
        .add_creature_from_oracle(P0, "Voracious Brood", 1, 1, BROOD)
        .id();
    s.with_counter(brood, CounterType::Plus1Plus1, 1);
    let victim = s.add_creature(P0, "Reference creature", 2, 2).id();
    let murder = s
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .id();
    let mut runner = s.build();
    assert_settled(&runner);
    cast_until_resolved(&mut runner, murder, &[victim]);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(
        trigger_instances(runner.state()),
        1,
        "one Voracious Brood trigger"
    );
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    // CR 603.2c: one matching subject supplies one additional counter.
    assert_eq!(
        runner.state().objects[&brood].counters(Reader::Outside)[&CounterType::Plus1Plus1],
        2
    );
}

const ZODIAC: &str = "When this creature is put into your graveyard from the battlefield, you may return it to your hand.";
const BROOD_COCKROACHES: &str = "When this creature is put into your graveyard from the battlefield, at the beginning of the next end step, you lose 1 life and return this card to your hand.";
const SPHINX: &str = "Flying\nWhen this creature is put into your graveyard from the battlefield, put it into your library third from the top.\nCascade (When you cast this spell, exile cards from the top of your library until you exile a nonland card that costs less. You may cast it without paying its mana cost. Put the exiled cards on the bottom in a random order.)";
const GUAN_YU: &str = "Horsemanship (This creature can't be blocked except by creatures with horsemanship.)\nWhen Guan Yu is put into your graveyard from the battlefield, you may shuffle Guan Yu into your library.";

fn accept_optional(runner: &mut GameRunner, expected_player: PlayerId) {
    let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
        panic!("expected optional effect: {:?}", runner.state().waiting_for);
    };
    assert_eq!(player, expected_player);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept optional effect");
    drain_to_optional_or_priority(runner);
}

/// V1 references: the owned positive bodies must complete, not just publish a trigger.
#[test]
fn v1_owned_self_bodies_complete() {
    for (name, text, keywords, power, toughness) in [
        ("Zodiac Dragon", ZODIAC, &[][..], 8, 8),
        ("Brood of Cockroaches", BROOD_COCKROACHES, &[][..], 1, 1),
        ("Enigma Sphinx", SPHINX, &["Flying", "Cascade"][..], 5, 4),
        (
            "Guan Yu, Sainted Warrior",
            GUAN_YU,
            &["Horsemanship"][..],
            3,
            5,
        ),
    ] {
        for controller in [P0, P1] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let source = s
                .add_creature(P0, name, power, toughness)
                .controlled_by(controller)
                .from_oracle_text_with_keywords(keywords, text)
                .id();
            let other = s
                .add_creature(
                    if name == "Guan Yu, Sainted Warrior" {
                        P1
                    } else {
                        P0
                    },
                    name,
                    power,
                    toughness,
                )
                .from_oracle_text_with_keywords(keywords, text)
                .id();
            s.with_library_top(P0, &["A", "B", "C", "D"]);
            let murder = s
                .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
                .id();
            let mut runner = s.build();
            assert_settled(&runner);
            assert_eq!(
                (
                    runner.state().objects[&source].owner,
                    runner.state().objects[&source].controller
                ),
                (P0, controller)
            );
            cast_until_resolved(&mut runner, murder, &[source]);
            assert_eq!(
                trigger_instances(runner.state()),
                usize::from(controller == P0),
                "{name}, controller={controller:?}"
            );
            assert_eq!(runner.state().objects[&other].zone, Zone::Battlefield);
            if controller == P1 {
                assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
                assert_settled(&runner);
                continue;
            }
            drain_to_optional_or_priority(&mut runner);
            if name == "Zodiac Dragon" || name == "Guan Yu, Sainted Warrior" {
                accept_optional(&mut runner, P0);
            }
            if name == "Brood of Cockroaches" {
                // CR 603.7a: the first trigger creates a delayed next-end-step ability.
                assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
                assert_eq!(runner.state().delayed_triggers.len(), 1);
                assert_settled(&runner);
                let before = life(&runner, P0);
                runner.advance_to_end_step();
                assert_eq!(runner.state().phase, Phase::DeclareAttackers);
                runner.declare_attackers(&[]).expect("declare no attackers");
                runner.advance_to_end_step();
                assert_eq!(runner.state().phase, Phase::End);
                drain_to_optional_or_priority(&mut runner);
                assert_eq!(life(&runner, P0) - before, -1);
            }
            assert_settled(&runner);
            let expected_zone = if name == "Enigma Sphinx" || name == "Guan Yu, Sainted Warrior" {
                Zone::Library
            } else {
                Zone::Hand
            };
            assert_eq!(
                runner.state().objects[&source].zone,
                expected_zone,
                "{name} completed its return"
            );
            if name == "Enigma Sphinx" {
                assert_eq!(
                    runner
                        .state()
                        .players
                        .iter()
                        .find(|p| p.id == P0)
                        .unwrap()
                        .library
                        .iter()
                        .nth(2),
                    Some(&source)
                );
            }
        }
    }
}

/// V2: a copied self ability is not a card-word observer.
#[test]
fn v2_copied_zodiac_token_triggers_but_cannot_return() {
    const COPY: &str = "Create a token that's a copy of target creature you control.\nFlashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let original = s
        .add_creature_from_oracle(P0, "Zodiac Dragon", 8, 8, ZODIAC)
        .id();
    let copy = s
        .add_spell_to_hand_from_oracle(P0, "Cackling Counterpart", true, COPY)
        .id();
    let murder = s
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .id();
    let mut runner = s.build();
    runner.cast(copy).target_object(original).resolve();
    assert_settled(&runner);
    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.name == "Zodiac Dragon")
        .map(|o| o.id)
        .collect();
    assert_eq!(tokens.len(), 1);
    let token = tokens[0];
    assert_eq!(
        (
            runner.state().objects[&token].owner,
            runner.state().objects[&token].controller
        ),
        (P0, P0)
    );
    cast_until_resolved(&mut runner, murder, &[token]);
    // CR 111.7: the token's matching ability triggers before it ceases to exist.
    assert_eq!(trigger_instances(runner.state()), 1);
    assert_eq!(runner.state().stack.last().unwrap().source_id, token);
    assert!(!runner.state().objects.contains_key(&token));
    drain_to_optional_or_priority(&mut runner);
    accept_optional(&mut runner, P0);
    assert_settled(&runner);
    // CR 111.8: a departed token cannot move again, even to its owner's hand.
    assert!(!runner.state().objects.contains_key(&token));
    assert_eq!(runner.state().objects[&original].zone, Zone::Battlefield);
    assert!(runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P0)
        .unwrap()
        .hand
        .iter()
        .all(|id| runner.state().objects[id].name != "Zodiac Dragon"));
}

const DUTIFUL: &str = "Whenever one or more cards are put into a library from anywhere, put a +1/+1 counter on this creature.\n{3}: Put target card from a graveyard on the bottom of its owner's library.";
const WAN_SHI_TONG: &str = "Flying\nWhen Wan Shi Tong enters, target nonland permanent's owner puts it into their library second from the top or on the bottom.\nWhenever one or more cards are put into a library from anywhere, create two 1/1 colorless Spirit creature tokens with \"This token can't block or be blocked by non-Spirit creatures.\"";

/// V6 reference: the two cards move in one batch; the caster, not the target, draws.
#[test]
fn v6_clear_the_mind_two_card_batch_resolves_each_observer_once() {
    for wan in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = if wan {
            s.add_creature(P0, "Wan Shi Tong, All-Knowing", 4, 4)
                .from_oracle_text_with_keywords(&["Flying"], WAN_SHI_TONG)
                .id()
        } else {
            s.add_creature_from_oracle(P0, "Dutiful Knowledge Seeker", 2, 2, DUTIFUL)
                .id()
        };
        s.with_graveyard(P0, &["Grave A", "Grave B"]);
        s.with_library_top(P0, &["Existing"]);
        let drawn = s.add_card_to_library_top(P1, "Drawn");
        let spell = s
            .add_spell_to_hand_from_oracle(
                P1,
                "Clear the Mind",
                false,
                "Target player shuffles their graveyard into their library.\nDraw a card.",
            )
            .id();
        let mut runner = s.build();
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        let moved: Vec<_> = runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P0)
            .unwrap()
            .graveyard
            .iter()
            .copied()
            .collect();
        assert_eq!(moved.len(), 2);
        assert_settled(&runner);
        cast_player_until_resolved(&mut runner, spell, P0);
        for id in moved {
            assert_eq!(runner.state().objects[&id].zone, Zone::Library);
        }
        assert!(runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P0)
            .unwrap()
            .graveyard
            .is_empty());
        assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
        // CR 603.2c: one or more cards in one batch produce one observer trigger.
        assert_eq!(trigger_instances(runner.state()), 1, "wan={wan}");
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        if wan {
            assert_eq!(
                runner
                    .state()
                    .objects
                    .values()
                    .filter(|o| o.is_token && o.name == "Spirit Token" && o.controller == P0)
                    .count(),
                2
            );
        } else {
            assert_eq!(
                runner.state().objects[&observer]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1),
                Some(&1)
            );
        }
    }
}

const OGLOR: &str = "At the beginning of your upkeep, look at the top two cards of your library, then put one of them into your graveyard.\nWhenever a creature card is put into your graveyard from your library or hand, it perpetually gains \"When this card leaves your graveyard, create a tapped 2/2 black Zombie creature token.\"";
const MILLSTONE: &str = "{2}, {T}: Target player mills two cards.";

fn activate_millstone_until_resolved(runner: &mut GameRunner, stone: ObjectId, target: PlayerId) {
    give_priority(runner, runner.state().objects[&stone].controller);
    runner
        .act(GameAction::ActivateAbility {
            source_id: stone,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Millstone");
    for _ in 0..8 {
        match runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(target)),
                    })
                    .expect("choose Millstone target");
            }
            WaitingFor::ManaPayment { .. } => {
                runner.act(GameAction::PassPriority).expect("pay Millstone");
            }
            WaitingFor::Priority { .. } => break,
            ref other => panic!("unexpected Millstone announcement: {other:?}"),
        }
    }
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == stone));
    finish_spell(runner, stone);
}

fn stage_library_creature(runner: &mut GameRunner, id: ObjectId) {
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types = vec![CoreType::Creature];
    obj.base_card_types = obj.card_types.clone();
}

/// V10o: complete the outer perpetual grant; its later moving-source trigger is excluded.
#[test]
fn v10o_oglor_library_union_installs_only_the_moved_creatures_grant() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let oglor = s
        .add_creature_from_oracle(P0, "Oglor, Devoted Assistant", 1, 1, OGLOR)
        .id();
    let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
    let land = s.add_land_to_library_top(P0, "Textless land").id();
    let creature = s.add_card_to_library_top(P0, "Textless creature");
    let unrelated = s
        .add_creature_to_graveyard(P0, "Unrelated creature", 2, 2)
        .id();
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
    );
    let mut runner = s.build();
    stage_library_creature(&mut runner, creature);
    assert_settled(&runner);
    activate_millstone_until_resolved(&mut runner, stone, P0);
    assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&land].zone, Zone::Graveyard);
    assert_eq!(trigger_instances(runner.state()), 1);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    let obj = &runner.state().objects[&creature];
    assert_eq!(obj.perpetual_mods.len(), 1);
    assert_eq!(obj.base_trigger_definitions.len(), 1);
    let granted = obj.base_trigger_definitions.first().unwrap();
    // CR 608.2c: the outer instruction installs the quoted ability on that creature.
    assert!(granted
        .zone_change_clauses
        .iter()
        .any(
            |clause| clause.origin == OriginConstraint::Equals(Zone::Graveyard)
                && clause.valid_card == Some(TargetFilter::SelfRef)
        ));
    assert!(
        matches!(granted.execute.as_ref().unwrap().effect.as_ref(), Effect::Token { name, tapped: true, .. } if name == "Zombie")
    );
    for id in [land, unrelated, oglor] {
        assert!(
            runner.state().objects[&id].perpetual_mods.is_empty(),
            "unrelated {id:?} received no grant"
        );
    }
}

/// V5v additive reference: one two-creature batch supplies exactly two counters.
#[test]
fn v5v_voracious_brood_two_milled_creatures_add_two_counters() {
    const BROOD: &str = "This creature enters with a +1/+1 counter on it for each creature card in your graveyard.\nWhenever one or more creature cards are put into your graveyard from anywhere, put that many +1/+1 counters on this creature.";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let brood = s
        .add_creature_from_oracle(P0, "Voracious Brood", 1, 1, BROOD)
        .id();
    let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
    let a = s.add_card_to_library_top(P0, "Creature A");
    let b = s.add_card_to_library_top(P0, "Creature B");
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
    );
    let mut runner = s.build();
    stage_library_creature(&mut runner, a);
    stage_library_creature(&mut runner, b);
    assert_settled(&runner);
    activate_millstone_until_resolved(&mut runner, stone, P0);
    assert_eq!(runner.state().objects[&a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&b].zone, Zone::Graveyard);
    // CR 603.2c: one batched trigger retains the quantity of both matching subjects.
    assert_eq!(trigger_instances(runner.state()), 1);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&brood]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
}

const PATRON: &str = "Rat offering (You may cast this spell any time you could cast an instant by sacrificing a Rat and paying the difference in mana costs between this and the sacrificed Rat. Mana cost includes color.)\nWhenever a permanent is put into an opponent's graveyard, that player loses 1 life.";
const ALARM: &str = "Create two 1/1 white Soldier creature tokens.";

/// V8: both co-departed observers see the complete mixed-ownership event.
#[test]
fn v8_co_departed_patrons_publish_four_plus_two_in_apnap_order() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let a = s
        .add_creature_from_oracle(P0, "Patron of the Nezumi", 6, 6, PATRON)
        .id();
    let b = s
        .add_creature_from_oracle(P1, "Patron of the Nezumi", 6, 6, PATRON)
        .id();
    let x = s.add_creature(P0, "X", 2, 2).controlled_by(P1).id();
    let y = s.add_creature(P1, "Y", 2, 2).controlled_by(P0).id();
    let alarm = s
        .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, ALARM)
        .id();
    let wrath = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Wrath of God",
            false,
            "Destroy all creatures. They can't be regenerated.",
        )
        .id();
    let mut runner = s.build();
    cast_until_resolved(&mut runner, alarm, &[]);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.name == "Soldier Token")
        .map(|o| o.id)
        .collect();
    assert_eq!(tokens.len(), 2);
    for (id, owner, controller) in [
        (a, P0, P0),
        (b, P1, P1),
        (x, P0, P1),
        (y, P1, P0),
        (tokens[0], P1, P1),
        (tokens[1], P1, P1),
    ] {
        assert_eq!(
            (
                runner.state().objects[&id].owner,
                runner.state().objects[&id].controller
            ),
            (owner, controller)
        );
    }
    let before = (life(&runner, P0), life(&runner, P1));
    cast_until_resolved(&mut runner, wrath, &[]);
    assert_eq!(
        trigger_instances(runner.state()),
        6,
        "co-departed observers retain all six triggers"
    );
    while let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).rev().collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("choose each APNAP group's order");
    }
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == a)
            .count(),
        4
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == b)
            .count(),
        2
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.controller)
            .collect::<Vec<_>>(),
        vec![P0, P0, P0, P0, P1, P1]
    );
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert_eq!(
        (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
        (-2, -4)
    );
    for (id, owner) in [(a, P0), (b, P1), (x, P0), (y, P1)] {
        assert_eq!(
            (
                runner.state().objects[&id].zone,
                runner.state().objects[&id].owner
            ),
            (Zone::Graveyard, owner)
        );
    }
    for token in tokens {
        assert!(!runner.state().objects.contains_key(&token));
    }
}

const AETHERMAGE: &str =
    "Whenever a permanent is returned to your hand, you may pay {1}. If you do, draw a card.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";

/// V3 reference: the existing pay/draw body completes on the unambiguous own bounce.
#[test]
fn v3_aethermage_own_bounce_payment_draws_exactly_one() {
    for (owner, controller, expected) in [(P0, P0, 1), (P0, P1, 1), (P1, P0, 0)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = s
            .add_creature_from_oracle(P0, "Azorius Aethermage", 1, 1, AETHERMAGE)
            .id();
        let victim = s
            .add_creature(owner, "Bounced creature", 2, 2)
            .controlled_by(controller)
            .id();
        let bounce = s
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .id();
        let drawn = s.add_card_to_library_top(P0, "Drawn reference");
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, observer, false, vec![])],
        );
        let mut runner = s.build();
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&victim].owner,
                runner.state().objects[&victim].controller
            ),
            (owner, controller)
        );
        cast_until_resolved(&mut runner, bounce, &[victim]);
        assert_eq!(runner.state().objects[&victim].zone, Zone::Hand);
        assert_eq!(
            trigger_instances(runner.state()),
            expected,
            "owner={owner:?}, controller={controller:?}"
        );
        drain_to_optional_or_priority(&mut runner);
        if expected == 1 {
            accept_optional(&mut runner, P0);
        }
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&drawn].zone,
            if expected == 1 {
                Zone::Hand
            } else {
                Zone::Library
            }
        );
        assert_eq!(
            runner
                .state()
                .players
                .iter()
                .find(|p| p.id == P0)
                .unwrap()
                .mana_pool
                .total(),
            usize::from(expected == 0)
        );
    }
}

const PRINCE: &str = "Whenever a permanent an opponent controls is put into a graveyard, put that card onto the battlefield under your control unless that opponent pays 3 life.";

/// V7p reference: the departure controller chooses; the owner is an independent player.
#[test]
fn v7p_prince_payment_and_decline_preserve_owner_and_chooser() {
    let p2 = PlayerId(2);
    for pay in [false, true] {
        let mut s = GameScenario::new_n_player(3, 7);
        s.at_phase(Phase::PreCombatMain);
        s.add_creature_from_oracle(P0, "Prince of Thralls", 7, 7, PRINCE);
        let victim = s
            .add_creature(p2, "Borrowed creature", 2, 2)
            .controlled_by(P1)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&victim].owner,
                runner.state().objects[&victim].controller
            ),
            (p2, P1)
        );
        let before = life(&runner, P1);
        cast_until_resolved(&mut runner, murder, &[victim]);
        assert_eq!(trigger_instances(runner.state()), 1);
        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("resolve Prince to payment");
        }
        let WaitingFor::UnlessPayment { player, .. } = runner.state().waiting_for else {
            panic!(
                "expected Prince payment, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P1);
        runner
            .act(GameAction::PayUnlessCost { pay })
            .expect("answer Prince payment");
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        // CR 608.2c: the opponent who controlled it pays; returning never changes owner.
        assert_eq!(life(&runner, P1) - before, if pay { -3 } else { 0 });
        assert_eq!(runner.state().objects[&victim].owner, p2);
        assert_eq!(
            runner.state().objects[&victim].zone,
            if pay {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        if !pay {
            assert_eq!(runner.state().objects[&victim].controller, P0);
        }
    }
}

fn mill_nonbattlefield_permanents(prince: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    if prince {
        s.add_creature_from_oracle(P0, "Prince of Thralls", 7, 7, PRINCE);
    } else {
        s.add_creature_from_oracle(P0, "Patron of the Nezumi", 6, 6, PATRON);
    }
    let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
    let a = s.add_card_to_library_top(P1, "Milled A");
    let b = s.add_card_to_library_top(P1, "Milled B");
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
    );
    let mut runner = s.build();
    stage_library_creature(&mut runner, a);
    stage_library_creature(&mut runner, b);
    assert_settled(&runner);
    let before = life(&runner, P1);
    activate_millstone_until_resolved(&mut runner, stone, P1);
    for id in [a, b] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    // CR 110.1: a permanent is on the battlefield, not a permanent card in a library.
    assert_eq!(
        trigger_instances(runner.state()),
        0,
        "prince={prince}: library cards are not departing permanents"
    );
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert_eq!(life(&runner, P1), before);
}

#[test]
fn v7_patron_ignores_milled_permanent_cards() {
    mill_nonbattlefield_permanents(false);
}

#[test]
fn v7p_prince_ignores_milled_permanent_cards() {
    mill_nonbattlefield_permanents(true);
}

const WARPED: &str =
    "Whenever a permanent is returned to a player's hand, that player discards a card.";

/// V4/V8h: owner binding survives capture, including when the observer is removed.
#[test]
fn v4_warped_devotion_owner_chooses_discard_with_and_without_source() {
    let p2 = PlayerId(2);
    for remove in [false, true] {
        let mut s = GameScenario::new_n_player(3, 7);
        s.at_phase(Phase::PreCombatMain);
        let observer = s
            .add_enchantment_from_oracle(P0, "Warped Devotion", WARPED)
            .id();
        let victim = s
            .add_creature(P1, "Bounced creature", 2, 2)
            .controlled_by(p2)
            .id();
        let chosen = s.add_card_to_hand(P1, "Chosen discard");
        s.add_card_to_hand(P1, "Keep");
        s.with_cards_in_hand(p2, &["Other A", "Other B"]);
        let bounce = s
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .id();
        let destroy = s
            .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&victim].owner,
                runner.state().objects[&victim].controller
            ),
            (P1, p2)
        );
        let p2_hand = runner
            .state()
            .players
            .iter()
            .find(|p| p.id == p2)
            .unwrap()
            .hand
            .clone();
        cast_until_resolved(&mut runner, bounce, &[victim]);
        assert_eq!(runner.state().objects[&victim].zone, Zone::Hand);
        assert_eq!(trigger_instances(runner.state()), 1);
        if remove {
            cast_until_resolved(&mut runner, destroy, &[observer]);
            assert_eq!(runner.state().objects[&observer].zone, Zone::Graveyard);
        }
        for _ in 0..16 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("resolve Devotion to discard");
        }
        let WaitingFor::DiscardChoice {
            player,
            cards,
            count,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected discard prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            *player, P1,
            "the hand's owner chooses, not its former controller"
        );
        assert_eq!(*count, 1);
        assert!(cards.contains(&chosen));
        runner
            .act(GameAction::SelectCards {
                cards: vec![chosen],
            })
            .expect("discard the selected nonreturned card");
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&chosen].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&victim].zone, Zone::Hand);
        assert_eq!(
            runner
                .state()
                .players
                .iter()
                .find(|p| p.id == p2)
                .unwrap()
                .hand,
            p2_hand
        );
    }
}

const RIDERS: &str = "Flying\nWhen this creature enters, return two creatures you control to their owner's hand.\nWhenever this creature or another creature is returned to your hand from the battlefield, create a 1/1 white Soldier creature token.";

#[test]
fn v3s_stormfront_self_and_other_returns_use_hand_owner() {
    for (self_return, owner, controller, expected) in [
        (false, P0, P0, 1),
        (true, P0, P0, 1),
        (false, P0, P1, 1),
        (false, P1, P0, 0),
        (true, P0, P1, 0),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature(P0, "Stormfront Riders", 4, 3)
            .controlled_by(if self_return { controller } else { P0 })
            .from_oracle_text_with_keywords(&["Flying"], RIDERS)
            .id();
        let victim = if self_return {
            source
        } else {
            s.add_creature(owner, "Other creature", 2, 2)
                .controlled_by(controller)
                .id()
        };
        let bounce = s
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&victim].owner,
                runner.state().objects[&victim].controller
            ),
            (owner, controller)
        );
        cast_until_resolved(&mut runner, bounce, &[victim]);
        assert_eq!(runner.state().objects[&victim].zone, Zone::Hand);
        assert_eq!(
            trigger_instances(runner.state()),
            expected,
            "self={self_return}, owner={owner:?}, controller={controller:?}"
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            runner
                .state()
                .objects
                .values()
                .filter(|o| o.is_token && o.name == "Soldier Token")
                .count(),
            expected
        );
    }
}

/// V1s: the other newly found self-head consumer retains its complete return body.
#[test]
fn v1s_unquenchable_fury_owned_returns_and_stolen_stays() {
    const FURY: &str = "Enchant creature\nEnchanted creature has \"Whenever this creature attacks, it deals X damage to defending player, where X is the number of cards in their hand.\"\nWhen this Aura is put into your graveyard from the battlefield, return it to your hand.";
    for controller in [P0, P1] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let host = s.add_creature(P0, "Enchanted creature", 2, 2).id();
        let aura = s
            .add_enchantment_from_oracle(P0, "Unquenchable Fury", FURY)
            .with_subtypes(vec!["Aura"])
            .controlled_by(controller)
            .id();
        let destroy = s
            .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT)
            .id();
        let mut runner = s.build();
        runner
            .state_mut()
            .objects
            .get_mut(&aura)
            .unwrap()
            .attached_to = Some(engine::game::game_object::AttachTarget::Object(host));
        engine::game::layers::evaluate_layers(runner.state_mut());
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&aura].owner,
                runner.state().objects[&aura].controller
            ),
            (P0, controller)
        );
        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(engine::game::game_object::AttachTarget::Object(host))
        );
        cast_until_resolved(&mut runner, destroy, &[aura]);
        assert_eq!(
            trigger_instances(runner.state()),
            usize::from(controller == P0)
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&aura].zone,
            if controller == P0 {
                Zone::Hand
            } else {
                Zone::Graveyard
            }
        );
    }
}

const FIELD: &str = "Prevent all damage that would be dealt to you by sources you don't control.\nWhen a card is put into your graveyard from anywhere, sacrifice this enchantment.";
const QUEST: &str = "Whenever a card is put into your graveyard from anywhere, you may put a quest counter on this enchantment.\nRemove five quest counters from this enchantment and sacrifice it: Target player shuffles their graveyard into their library.";
const HAUNT: &str = "Flying, lifelink\nWhenever The Haunt of Hightower attacks, defending player discards a card.\nWhenever a card is put into an opponent's graveyard from anywhere, put a +1/+1 counter on The Haunt of Hightower.";
const MEMENTO: &str =
    "Whenever a creature card is put into an opponent's graveyard from anywhere, you gain 1 life.";

fn card_observer_victim_pairs(name: &str, text: &str, opponent: bool) {
    let qualifying_owner = if opponent { P1 } else { P0 };
    for (token, owner, controller, expected) in [
        (false, qualifying_owner, qualifying_owner, 1),
        (true, qualifying_owner, qualifying_owner, 0),
        (false, qualifying_owner, if opponent { P0 } else { P1 }, 1),
        (false, if opponent { P0 } else { P1 }, qualifying_owner, 0),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = match name {
            "The Haunt of Hightower" => s
                .add_creature(P0, name, 3, 3)
                .from_oracle_text_with_keywords(&["Flying", "Lifelink"], text)
                .id(),
            "Profane Memento" => s.add_artifact_from_oracle(P0, name, text).id(),
            "Energy Field" | "Quest for Ancient Secrets" => s
                .add_spell_to_hand_from_oracle(P0, name, false, text)
                .as_enchantment()
                .id(),
            "Bloodchief Ascension" => s.add_enchantment_from_oracle(P0, name, text).id(),
            _ => unreachable!("only the named real-card observers use this fixture"),
        };
        if name == "Bloodchief Ascension" {
            s.with_counter(observer, CounterType::Generic("quest".into()), 3);
        }
        let printed = s
            .add_creature(owner, "Printed victim", 2, 2)
            .controlled_by(controller)
            .id();
        let alarm = s
            .add_spell_to_hand_from_oracle(owner, "Raise the Alarm", true, ALARM)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(if opponent { P0 } else { P1 }, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        cast_until_resolved(&mut runner, alarm, &[]);
        drain_to_optional_or_priority(&mut runner);
        if name == "Bloodchief Ascension" && owner == P1 {
            let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
                panic!("Bloodchief setup must offer the spell-card trigger");
            };
            assert_eq!(player, P0);
            runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .expect("decline setup trigger");
            drain_to_optional_or_priority(&mut runner);
        }
        if !opponent {
            give_priority(&mut runner, P0);
            runner.cast(observer).resolve();
        }
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&observer].zone, Zone::Battlefield);
        let victim = if token {
            let tokens: Vec<_> = runner
                .state()
                .objects
                .values()
                .filter(|o| o.is_token && o.name == "Soldier Token" && o.owner == owner)
                .map(|o| o.id)
                .collect();
            assert_eq!(tokens.len(), 2);
            tokens[0]
        } else {
            printed
        };
        assert_eq!(
            (
                runner.state().objects[&victim].owner,
                runner.state().objects[&victim].controller
            ),
            (owner, controller)
        );
        let before = (life(&runner, P0), life(&runner, P1));
        let counter_type = if name == "Quest for Ancient Secrets" {
            CounterType::Generic("quest".into())
        } else {
            CounterType::Plus1Plus1
        };
        let counters = runner.state().objects[&observer]
            .counters(Reader::Outside)
            .get(&counter_type)
            .copied()
            .unwrap_or(0);
        cast_until_resolved(&mut runner, murder, &[victim]);
        if token {
            assert!(!runner.state().objects.contains_key(&victim));
        } else {
            assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        }
        assert_eq!(
            trigger_instances(runner.state()),
            expected,
            "{name}: token={token}, owner={owner:?}, controller={controller:?}"
        );
        drain_to_optional_or_priority(&mut runner);
        if expected == 1 && matches!(name, "Quest for Ancient Secrets" | "Bloodchief Ascension") {
            accept_optional(&mut runner, P0);
        }
        assert_settled(&runner);
        match name {
            "Energy Field" => assert_eq!(
                runner.state().objects[&observer].zone,
                if expected == 1 {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            ),
            "Quest for Ancient Secrets" | "The Haunt of Hightower" => assert_eq!(
                runner.state().objects[&observer]
                    .counters(Reader::Outside)
                    .get(&counter_type)
                    .copied()
                    .unwrap_or(0)
                    - counters,
                expected as u32
            ),
            "Bloodchief Ascension" => assert_eq!(
                (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
                if expected == 1 { (2, -2) } else { (0, 0) }
            ),
            "Profane Memento" => assert_eq!(
                (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
                (expected as i32, 0)
            ),
            _ => unreachable!(),
        }
    }
}

#[test]
fn v5_energy_field_card_token_and_ownership_pairs() {
    card_observer_victim_pairs("Energy Field", FIELD, false);
}
#[test]
fn v5_quest_card_token_and_ownership_pairs() {
    card_observer_victim_pairs("Quest for Ancient Secrets", QUEST, false);
}
#[test]
fn v5_bloodchief_card_token_and_ownership_pairs() {
    card_observer_victim_pairs("Bloodchief Ascension", BLOODCHIEF, true);
}
#[test]
fn v5_haunt_card_token_and_ownership_pairs() {
    card_observer_victim_pairs("The Haunt of Hightower", HAUNT, true);
}
#[test]
fn v5p_memento_card_token_and_ownership_pairs() {
    card_observer_victim_pairs("Profane Memento", MEMENTO, true);
}

/// V10c: controller-position anaphors must not be rewritten to destination ownership.
#[test]
fn v10c_departure_controller_recipients_remain_independent_of_owner() {
    const PAIN: &str = "Menace\nWhenever a player casts their first spell each turn, they create a Treasure token.\nWhenever an artifact an opponent controls is put into a graveyard from the battlefield, this creature deals 1 damage to that player.";
    const WURM: &str = "When this creature enters, creatures your opponents control get -2/-2 until end of turn.\nWhenever a creature an opponent controls dies, that player loses 2 life.";
    for pain in [false, true] {
        for (owner, controller, expected) in [(P0, P1, 1), (P1, P0, 0)] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            if pain {
                s.add_creature(P0, "Pain Distributor", 2, 3)
                    .from_oracle_text_with_keywords(&["Menace"], PAIN);
            } else {
                s.add_creature_from_oracle(P0, "Massacre Wurm", 6, 5, WURM);
            }
            let victim = s
                .add_creature(owner, "Artifact creature", 2, 2)
                .as_artifact_creature()
                .controlled_by(controller)
                .id();
            let murder = s
                .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
                .id();
            let mut runner = s.build();
            assert_settled(&runner);
            assert_eq!(
                (
                    runner.state().objects[&victim].owner,
                    runner.state().objects[&victim].controller
                ),
                (owner, controller)
            );
            let before = (life(&runner, P0), life(&runner, P1));
            cast_until_resolved(&mut runner, murder, &[victim]);
            assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
            assert_eq!(trigger_instances(runner.state()), expected);
            drain_to_optional_or_priority(&mut runner);
            assert_settled(&runner);
            assert_eq!(
                (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
                (0, -(expected as i32) * if pain { 1 } else { 2 })
            );
        }
    }
}

/// V10k: the shared grammar preserves each disjunct's origin and card noun.
#[test]
fn v10k_syr_konrad_three_routes_exclude_lands_and_own_death() {
    const KONRAD: &str = "Whenever another creature dies, or a creature card is put into a graveyard from anywhere other than the battlefield, or a creature card leaves your graveyard, Syr Konrad deals 1 damage to each opponent.\n{1}{B}: Each player mills a card. (They each put the top card of their library into their graveyard.)";
    for route in 0..5 {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature_from_oracle(P0, "Syr Konrad, the Grim", 5, 4, KONRAD)
            .id();
        let victim = s.add_creature(P1, "Dying creature", 2, 2).id();
        let returning = s
            .add_creature_to_graveyard(P0, "Returning creature", 2, 2)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let raise = s
            .add_spell_to_hand_from_oracle(
                P0,
                "Raise Dead",
                false,
                "Return target creature card from your graveyard to your hand.",
            )
            .id();
        let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
        let land = s.add_land_to_library_top(P1, "Land A").id();
        let top = if route == 3 {
            s.add_land_to_library_top(P1, "Land B").id()
        } else {
            s.add_card_to_library_top(P1, "Milled creature")
        };
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
        );
        let mut runner = s.build();
        if route != 3 {
            stage_library_creature(&mut runner, top);
        }
        assert_settled(&runner);
        let before = life(&runner, P1);
        match route {
            0 => cast_until_resolved(&mut runner, murder, &[victim]),
            1 | 3 => {
                activate_millstone_until_resolved(&mut runner, stone, P1);
                assert_eq!(runner.state().objects[&land].zone, Zone::Graveyard);
                assert_eq!(runner.state().objects[&top].zone, Zone::Graveyard);
            }
            2 => {
                cast_until_resolved(&mut runner, raise, &[returning]);
                assert_eq!(runner.state().objects[&returning].zone, Zone::Hand);
            }
            4 => cast_until_resolved(&mut runner, murder, &[source]),
            _ => unreachable!(),
        }
        let expected = usize::from(route < 3);
        assert_eq!(
            trigger_instances(runner.state()),
            expected,
            "Konrad route {route}"
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(life(&runner, P1) - before, -(expected as i32));
    }
}

/// V11: a library-origin positive guards the battlefield-token negative.
#[test]
fn v11_devourer_mill_pumps_but_token_death_does_not() {
    const DEVOURER: &str = "Whenever one or more cards are put into your graveyard from your library, this creature gets +1/+1 until end of turn and can't be blocked this turn.\n{1}{U}{B}: Mill a card.";
    for mill in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature_from_oracle(P0, "Devourer of Memory", 2, 1, DEVOURER)
            .id();
        let library = s.add_card_to_library_top(P0, "Milled card");
        let alarm = s
            .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, ALARM)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        s.with_mana_pool(
            P0,
            [ManaType::Colorless, ManaType::Blue, ManaType::Black]
                .into_iter()
                .map(|color| ManaUnit::new(color, source, false, vec![]))
                .collect(),
        );
        let mut runner = s.build();
        cast_until_resolved(&mut runner, alarm, &[]);
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        if mill {
            give_priority(&mut runner, P0);
            runner
                .act(GameAction::ActivateAbility {
                    source_id: source,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("activate printed mill");
            for _ in 0..16 {
                if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                    && !runner.state().stack.iter().any(|e| {
                        e.source_id == source
                            && matches!(e.kind, StackEntryKind::ActivatedAbility { .. })
                    })
                {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pay and resolve mill activation");
            }
            assert_eq!(runner.state().objects[&library].zone, Zone::Graveyard);
        } else {
            let token = runner
                .state()
                .objects
                .values()
                .find(|o| o.is_token && o.name == "Soldier Token")
                .unwrap()
                .id;
            cast_until_resolved(&mut runner, murder, &[token]);
            assert!(!runner.state().objects.contains_key(&token));
        }
        assert_eq!(trigger_instances(runner.state()), usize::from(mill));
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        let obj = &runner.state().objects[&source];
        assert_eq!(
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
            if mill {
                (Some(3), Some(2))
            } else {
                (Some(2), Some(1))
            }
        );
    }
}

/// CR 608.2c + CR 611.2c + CR 509.1b: Devourer of Memory — "Whenever one
/// or more cards are put into your graveyard from your library, this
/// creature gets +1/+1 until end of turn and can't be blocked this turn."
/// The evasion remainder binds the source itself (affected SelfRef, no
/// target slot) through the SelfRef installer. This extends the V11
/// printed-mill setup through combat and proves both halves behaviorally:
/// the Devourer is pumped and the same wall can block a decoy attacker but
/// is rejected from blocking the Devourer, and 3 damage lands from it.
/// REVERT-FAIL: with the unbound parse the wall→devourer block is accepted,
/// so the rejection assertion fails (and the damage assertion flips with it).
#[test]
fn devourer_mill_pumps_and_makes_unblockable() {
    const DEVOURER_SELF: &str = "Whenever one or more cards are put into your graveyard from your library, this creature gets +1/+1 until end of turn and can't be blocked this turn.\n{1}{U}{B}: Mill a card.";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = s
        .add_creature_from_oracle(P0, "Devourer of Memory", 2, 1, DEVOURER_SELF)
        .id();
    // Decoy attacker: blockable, so the DeclareBlockers prompt opens (with
    // only an unblockable attacker the engine skips declaring entirely).
    let bears = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let wall = s.add_creature(P1, "Wall of Omens", 0, 4).id();
    let library = s.add_card_to_library_top(P0, "Milled card");
    s.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Blue, ManaType::Black]
            .into_iter()
            .map(|color| ManaUnit::new(color, source, false, vec![]))
            .collect(),
    );
    let mut runner = s.build();

    // Activate the printed mill (V11 flow); the self-pump trigger resolves
    // through the SelfRef installer with no target prompt (CR 608.2c).
    give_priority(&mut runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate printed mill");
    for _ in 0..16 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && !runner.state().stack.iter().any(|e| {
                e.source_id == source && matches!(e.kind, StackEntryKind::ActivatedAbility { .. })
            })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pay and resolve mill activation");
    }
    assert_eq!(runner.state().objects[&library].zone, Zone::Graveyard);
    assert_eq!(trigger_instances(runner.state()), 1);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);

    // The pump half lands on the Devourer itself.
    let obj = &runner.state().objects[&source];
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(2))
    );

    // Attack with the pumped Devourer and the decoy bears.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (source, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected waiting state: {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "expected DeclareBlockers, got {:?}",
        runner.state().waiting_for
    );

    // The evasion half: blocking the Devourer is illegal (CR 509.1b).
    let blocked = runner.act(GameAction::DeclareBlockers {
        assignments: vec![(wall, source)],
    });
    assert!(
        blocked.is_err(),
        "blocking an unblockable attacker must be rejected: {blocked:?}"
    );

    // Reach-guard: the same wall CAN block the decoy bears, so the rejection
    // above proves evasion rather than an inability to block at all.
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(wall, bears)],
        })
        .expect("blocking the decoy bears is legal");

    // The pumped power half lands as 3 combat damage from the unblocked
    // Devourer (CR 510.1b); the blocked bears deal none to P1.
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -3);
}

/// CR 400.7 + CR 509.1b + CR 611.2c: Devourer of Memory — "Whenever one
/// or more cards are put into your graveyard from your library, this
/// creature gets +1/+1 until end of turn and can't be blocked this turn."
/// The evasion remainder binds the source incarnation as `SpecificObject`
/// through the SelfRef installer, so it ends when the Devourer leaves the
/// battlefield: a Cloudshift blink (same storage id, bumped incarnation)
/// drops both halves, and the returned Devourer — hasty via Mass Hysteria
/// so it can attack in an additional combat from Relentless Assault, all
/// in the same turn — is legally blockable. Pre-blink the same block is
/// rejected, proving the evasion was live before the blink.
/// REVERT-FAIL: with the broadcast intact-filter branch admitting SelfRef,
/// the TCE survives the blink (the layer matcher resolves SelfRef by
/// storage id) and the post-blink block is still rejected.
#[test]
fn devourer_blink_drops_evasion_returned_devourer_is_blockable() {
    const DEVOURER_BLINK: &str = "Whenever one or more cards are put into your graveyard from your library, this creature gets +1/+1 until end of turn and can't be blocked this turn.\n{1}{U}{B}: Mill a card.";
    const MASS_HYSTERIA: &str = "All creatures have haste.";
    const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
    const RELENTLESS_ASSAULT: &str = "Untap all creatures that attacked this turn. After this main phase, there is an additional combat phase followed by an additional main phase.";
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let devourer = s
        .add_creature_from_oracle(P0, "Devourer of Memory", 2, 1, DEVOURER_BLINK)
        .id();
    let giant = s.add_creature(P0, "Hill Giant", 3, 3).id();
    s.add_enchantment_from_oracle(P0, "Mass Hysteria", MASS_HYSTERIA);
    // Two blockers: the first dies blocking the giant in combat 1, the
    // second proves the pre-blink rejection and post-blink acceptance.
    let bears_one = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bears_two = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let library = s.add_card_to_library_top(P0, "Milled card");
    let cloudshift = s
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .id();
    let relentless = s
        .add_spell_to_hand_from_oracle(P0, "Relentless Assault", false, RELENTLESS_ASSAULT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 3,
        })
        .id();
    s.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Blue, ManaType::Black]
            .into_iter()
            .map(|color| ManaUnit::new(color, devourer, false, vec![]))
            .collect(),
    );
    let mut runner = s.build();

    // Activate the printed mill; the self-pump trigger resolves through the
    // SelfRef installer with no target prompt (CR 608.2c).
    give_priority(&mut runner, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: devourer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate printed mill");
    for _ in 0..16 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && !runner.state().stack.iter().any(|e| {
                e.source_id == devourer && matches!(e.kind, StackEntryKind::ActivatedAbility { .. })
            })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pay and resolve mill activation");
    }
    assert_eq!(runner.state().objects[&library].zone, Zone::Graveyard);
    assert_eq!(trigger_instances(runner.state()), 1);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);

    // The pump half lands on the Devourer itself, with the evasion graft.
    let obj = &runner.state().objects[&devourer];
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(3), Some(2))
    );
    assert!(
        has_cant_be_blocked_static(runner.state(), devourer),
        "the pumped Devourer can't be blocked"
    );

    // Combat 1: attack with the pumped Devourer and the decoy giant.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (devourer, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    drive_to_declare_blockers(&mut runner);

    // Pre-blink: blocking the Devourer is illegal (CR 509.1b).
    let blocked = runner.act(GameAction::DeclareBlockers {
        assignments: vec![(bears_two, devourer)],
    });
    assert!(
        blocked.is_err(),
        "blocking an unblockable attacker must be rejected: {blocked:?}"
    );

    // The first bears CAN block the decoy giant (and dies doing so).
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears_one, giant)],
        })
        .expect("blocking the decoy giant is legal");
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -3);
    assert!(
        !runner.state().objects.contains_key(&bears_one)
            || runner.state().objects[&bears_one].zone != Zone::Battlefield,
        "reach guard: the first bears died blocking the giant"
    );

    // Drive to the post-combat main phase.
    for _ in 0..32 {
        if runner.state().phase == Phase::PostCombatMain
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected state leaving combat 1: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "reach guard: combat 1 ended in the post-combat main phase"
    );

    // Blink the Devourer: CR 400.7 makes the returned permanent (same
    // storage id, bumped incarnation) a new object.
    let incarnation_before = runner.state().objects[&devourer].incarnation;
    add_mana(&mut runner, P0, ManaType::White, 1);
    cast_until_resolved(&mut runner, cloudshift, &[devourer]);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&devourer].zone,
        Zone::Battlefield,
        "reach guard: Cloudshift returned the Devourer"
    );
    assert_ne!(
        runner.state().objects[&devourer].incarnation,
        incarnation_before,
        "reach guard: Cloudshift made a new object (CR 400.7)"
    );
    // Both halves left with the old incarnation.
    let obj = &runner.state().objects[&devourer];
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(2), Some(1))
    );
    assert!(
        !has_cant_be_blocked_static(runner.state(), devourer),
        "the returned Devourer lost the evasion with its old incarnation"
    );

    // An additional combat from Relentless Assault (same turn, so the
    // "until end of turn" window is still open — a surviving TCE would
    // still apply). It untaps the giant, which attacked in combat 1.
    add_mana(&mut runner, P0, ManaType::Colorless, 3);
    add_mana(&mut runner, P0, ManaType::Red, 2);
    cast_until_resolved(&mut runner, relentless, &[]);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert!(
        !runner.state().objects[&giant].tapped,
        "reach guard: Relentless Assault untapped the giant"
    );

    // Combat 2: the returned Devourer attacks (hasty via Mass Hysteria).
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (devourer, AttackTarget::Player(P1)),
            (giant, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers in the additional combat");
    drive_to_declare_blockers(&mut runner);

    // Post-blink: blocking the returned Devourer is legal (CR 400.7).
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(bears_two, devourer)],
        })
        .expect("blocking the returned Devourer is legal");

    // The blocked Devourer deals none to P1; the unblocked giant deals 3.
    let outcome = runner.combat_damage();
    outcome.assert_life_delta(P1, -3);
}

/// S1 SHAPE: no printed qualified-library consumer exists. The nearest printed
/// unqualified Dutiful head remains executable through the public parser.
#[test]
fn s1_qualified_library_heads_stay_unsupported() {
    for (name, oracle) in [
        ("Dutiful Knowledge Seeker", DUTIFUL),
        ("Patron of the Nezumi", PATRON),
        ("Oglor, Devoted Assistant", OGLOR),
    ] {
        let parsed = parse_oracle_text(oracle, name, &[], &[], &[]);
        assert!(
            parsed.triggers.iter().any(|t| matches!(
                t.mode,
                TriggerMode::ChangesZone | TriggerMode::ChangesZoneAll
            )),
            "{name}: {parsed:?}"
        );
    }
    for oracle in [
        "Whenever one or more cards are put into your library from anywhere, put a +1/+1 counter on this creature.",
        "Whenever one or more cards are put into an opponent's library from anywhere, put a +1/+1 counter on this creature.",
    ] {
        let parsed = parse_oracle_text(oracle, "Unsupported nearest printed head", &[], &[], &[]);
        assert_eq!(parsed.triggers.len(), 1, "{oracle}: {parsed:?}");
        assert!(matches!(parsed.triggers[0].mode, TriggerMode::Unknown(_)), "{oracle}: {parsed:?}");
    }
}

/// V5b/V5v: trigger count is the discriminator; a ceased token can produce a
/// zero "that many" quantity even when incorrectly admitted by a typed head.
fn typed_batched_card_heads_reject_tokens_and_resolve_cards(robot: bool) {
    const ROBOT: &str = "Whenever one or more creature cards are put into your graveyard from anywhere, you draw a card, lose 1 life, and put a plan counter on this enchantment.\nWhen the third plan counter is put on this enchantment, sacrifice it and create three 2/2 colorless Robot Villain artifact creature tokens.";
    const BROOD: &str = "This creature enters with a +1/+1 counter on it for each creature card in your graveyard.\nWhenever one or more creature cards are put into your graveyard from anywhere, put that many +1/+1 counters on this creature.";
    for token in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = if robot {
            s.add_enchantment_from_oracle(P0, "Robot Domination", ROBOT)
                .id()
        } else {
            s.add_creature_from_oracle(P0, "Voracious Brood", 1, 1, BROOD)
                .id()
        };
        let victim = s.add_creature(P0, "Nontoken victim", 2, 2).id();
        let alarm = s
            .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, ALARM)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let drawn = s.add_card_to_library_top(P0, "Robot draw");
        let mut runner = s.build();
        cast_until_resolved(&mut runner, alarm, &[]);
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        let victim = if token {
            runner
                .state()
                .objects
                .values()
                .find(|o| o.is_token && o.name == "Soldier Token")
                .unwrap()
                .id
        } else {
            victim
        };
        let before_life = life(&runner, P0);
        let before_hand = runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P0)
            .unwrap()
            .hand
            .clone();
        let counter = if robot {
            CounterType::Generic("plan".into())
        } else {
            CounterType::Plus1Plus1
        };
        let before_counter = runner.state().objects[&observer]
            .counters(Reader::Outside)
            .get(&counter)
            .copied()
            .unwrap_or(0);
        cast_until_resolved(&mut runner, murder, &[victim]);
        // CR 108.2b + CR 603.2c: card nouns exclude the ceased token.
        assert_eq!(
            trigger_instances(runner.state()),
            usize::from(!token),
            "robot={robot}, token={token}"
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&observer]
                .counters(Reader::Outside)
                .get(&counter)
                .copied()
                .unwrap_or(0)
                - before_counter,
            u32::from(!token)
        );
        assert_eq!(
            life(&runner, P0) - before_life,
            if robot && !token { -1 } else { 0 }
        );
        if robot && !token {
            assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
        } else {
            assert_eq!(
                runner
                    .state()
                    .players
                    .iter()
                    .find(|p| p.id == P0)
                    .unwrap()
                    .hand,
                before_hand
            );
        }
    }
}

#[test]
fn v5b_typed_batched_card_head_rejects_tokens_and_resolves_cards() {
    typed_batched_card_heads_reject_tokens_and_resolve_cards(true);
}

#[test]
fn v5v_typed_batched_card_head_rejects_tokens_and_resolves_cards() {
    typed_batched_card_heads_reject_tokens_and_resolve_cards(false);
}

/// V5d: the delayed observer consumes the original record after token purge.
#[test]
fn v5d_duskmantle_delayed_card_head_rejects_token_death() {
    const GUILDMAGE: &str = "{1}{U}{B}: Whenever a card is put into an opponent's graveyard from anywhere this turn, that player loses 1 life.\n{2}{U}{B}: Target player mills two cards.";
    for token in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature_from_oracle(P0, "Duskmantle Guildmage", 2, 2, GUILDMAGE)
            .id();
        let printed = s.add_creature(P1, "Printed victim", 2, 2).id();
        let alarm = s
            .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, ALARM)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        s.with_mana_pool(
            P0,
            [ManaType::Colorless, ManaType::Blue, ManaType::Black]
                .into_iter()
                .map(|color| ManaUnit::new(color, source, false, vec![]))
                .collect(),
        );
        let mut runner = s.build();
        cast_until_resolved(&mut runner, alarm, &[]);
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        let ability = runner.state().objects[&source]
            .abilities
            .iter()
            .position(|a| matches!(*a.effect, Effect::CreateDelayedTrigger { .. }))
            .unwrap();
        give_priority(&mut runner, P0);
        runner.activate(source, ability).resolve();
        assert_eq!(runner.state().delayed_triggers.len(), 1);
        assert_settled(&runner);
        let victim = if token {
            runner
                .state()
                .objects
                .values()
                .find(|o| o.is_token && o.name == "Soldier Token")
                .unwrap()
                .id
        } else {
            printed
        };
        let before = (life(&runner, P0), life(&runner, P1));
        cast_until_resolved(&mut runner, murder, &[victim]);
        assert_eq!(trigger_instances(runner.state()), usize::from(!token));
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
            (0, if token { 0 } else { -1 })
        );
    }
}

/// V6: Oust rewards departure control independently of the library card noun.
#[test]
fn v6_library_observers_oust_token_and_card_pairs() {
    for wan in [false, true] {
        for token in [false, true] {
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            let observer = if wan {
                s.add_creature(P0, "Wan Shi Tong, All-Knowing", 4, 4)
                    .from_oracle_text_with_keywords(&["Flying"], WAN_SHI_TONG)
                    .id()
            } else {
                s.add_creature_from_oracle(P0, "Dutiful Knowledge Seeker", 2, 2, DUTIFUL)
                    .id()
            };
            let printed = s.add_creature(P1, "Ousted creature", 2, 2).id();
            let alarm = s
                .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, ALARM)
                .id();
            let oust = s.add_spell_to_hand_from_oracle(P0, "Oust", false,
                "Put target creature into its owner's library second from the top. Its controller gains 3 life.").id();
            s.with_library_top(P1, &["Top", "Bottom"]);
            let mut runner = s.build();
            cast_until_resolved(&mut runner, alarm, &[]);
            drain_to_optional_or_priority(&mut runner);
            assert_settled(&runner);
            let victim = if token {
                runner
                    .state()
                    .objects
                    .values()
                    .find(|o| o.is_token && o.name == "Soldier Token")
                    .unwrap()
                    .id
            } else {
                printed
            };
            let before = life(&runner, P1);
            cast_until_resolved(&mut runner, oust, &[victim]);
            assert_eq!(life(&runner, P1) - before, 3);
            assert_eq!(trigger_instances(runner.state()), usize::from(!token));
            if token {
                assert!(!runner.state().objects.contains_key(&victim));
            } else {
                let player = runner.state().players.iter().find(|p| p.id == P1).unwrap();
                assert_eq!(player.library.iter().nth(1), Some(&victim));
            }
            drain_to_optional_or_priority(&mut runner);
            assert_settled(&runner);
            if wan {
                assert_eq!(
                    runner
                        .state()
                        .objects
                        .values()
                        .filter(|o| o.is_token && o.name == "Spirit Token")
                        .count(),
                    if token { 0 } else { 2 }
                );
            } else {
                assert_eq!(
                    runner.state().objects[&observer]
                        .counters(Reader::Outside)
                        .get(&CounterType::Plus1Plus1)
                        .copied()
                        .unwrap_or(0),
                    u32::from(!token)
                );
            }
        }
    }
}

/// V7/V7a: origin, destination owner, and subject control are independent.
#[test]
fn v7_v7a_patron_and_marvel_origin_and_owner_controller_pairs() {
    const MARVEL: &str = "Whenever a permanent you control is put into a graveyard, you get {E} (an energy counter).\n{T}, Pay six {E}: Look at the top six cards of your library. You may cast a spell from among them without paying its mana cost. Put the rest on the bottom of your library in a random order.";
    let p2 = PlayerId(2);
    for marvel in [false, true] {
        for route in 0..5 {
            let mut s = GameScenario::new_n_player(3, 7);
            s.at_phase(Phase::PreCombatMain);
            if marvel {
                s.add_artifact_from_oracle(P0, "Aetherworks Marvel", MARVEL);
            } else {
                s.add_creature_from_oracle(P0, "Patron of the Nezumi", 6, 6, PATRON);
            }
            let holder = if marvel { P0 } else { P1 };
            let (owner, controller) = if route == 3 {
                (P0, P1)
            } else {
                (P1, if marvel { P0 } else { p2 })
            };
            let victim = s
                .add_creature(owner, "Split permanent", 2, 2)
                .controlled_by(controller)
                .id();
            let alarm = s
                .add_spell_to_hand_from_oracle(holder, "Raise the Alarm", true, ALARM)
                .id();
            let murder = s
                .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
                .id();
            let discard = s
                .add_spell_to_hand_from_oracle(
                    P0,
                    "Mind Rot",
                    false,
                    "Target player discards two cards.",
                )
                .id();
            let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
            let a = s.add_card_to_library_top(holder, "Milled A");
            let b = s.add_card_to_library_top(holder, "Milled B");
            let held_a = s.add_card_to_hand(holder, "Held A");
            let held_b = s.add_card_to_hand(holder, "Held B");
            s.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
            );
            let mut runner = s.build();
            for id in [a, b, held_a, held_b] {
                stage_library_creature(&mut runner, id);
            }
            cast_until_resolved(&mut runner, alarm, &[]);
            drain_to_optional_or_priority(&mut runner);
            assert_settled(&runner);
            let before = life(&runner, P1);
            let other_lives = (life(&runner, P0), life(&runner, p2));
            match route {
                0 => activate_millstone_until_resolved(&mut runner, stone, holder),
                1 => {
                    give_priority(&mut runner, P0);
                    runner
                        .cast(discard)
                        .target_player(holder)
                        .discard(&[held_a, held_b])
                        .commit();
                    finish_spell(&mut runner, discard);
                    if holder == P0 {
                        let WaitingFor::DiscardChoice {
                            player,
                            count,
                            cards,
                            ..
                        } = &runner.state().waiting_for
                        else {
                            panic!("Marvel fixture must choose two of its three held cards");
                        };
                        assert_eq!((*player, *count), (P0, 2));
                        assert!(cards.contains(&held_a) && cards.contains(&held_b));
                        runner
                            .act(GameAction::SelectCards {
                                cards: vec![held_b, held_a],
                            })
                            .unwrap();
                    }
                    assert_eq!(runner.state().objects[&held_a].zone, Zone::Graveyard);
                    assert_eq!(runner.state().objects[&held_b].zone, Zone::Graveyard);
                }
                2 | 3 => {
                    assert_eq!(
                        (
                            runner.state().objects[&victim].owner,
                            runner.state().objects[&victim].controller
                        ),
                        (owner, controller)
                    );
                    cast_until_resolved(&mut runner, murder, &[victim]);
                }
                4 => {
                    let token = runner
                        .state()
                        .objects
                        .values()
                        .find(|o| o.is_token && o.name == "Soldier Token")
                        .unwrap()
                        .id;
                    cast_until_resolved(&mut runner, murder, &[token]);
                }
                _ => unreachable!(),
            }
            let expected = usize::from(route == 2 || route == 4);
            assert_eq!(
                trigger_instances(runner.state()),
                expected,
                "marvel={marvel}, route={route}"
            );
            drain_to_optional_or_priority(&mut runner);
            assert_settled(&runner);
            if marvel {
                assert_eq!(
                    runner
                        .state()
                        .players
                        .iter()
                        .find(|p| p.id == P0)
                        .unwrap()
                        .energy,
                    expected as u32
                );
            } else {
                assert_eq!(life(&runner, P1) - before, -(expected as i32));
            }
            assert_eq!((life(&runner, P0), life(&runner, p2)), other_lives);
        }
    }
}

/// V9(a/b/c): false at publication, false on resolution, and declined optional.
#[test]
fn v9_bloodchief_condition_rechecks_and_optional_decline() {
    for (initial, remove_counters, accept) in [
        (2, false, true),
        (3, true, true),
        (3, false, false),
        (3, false, true),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = s
            .add_enchantment_from_oracle(P0, "Bloodchief Ascension", BLOODCHIEF)
            .id();
        s.with_counter(observer, CounterType::Generic("quest".into()), initial);
        let hexmage = s
            .add_creature(P0, "Vampire Hexmage", 2, 1)
            .from_oracle_text_with_keywords(
                &["First strike"],
                "First strike\nSacrifice this creature: Remove all counters from target permanent.",
            )
            .id();
        let victim = s.add_creature(P1, "Dying card", 2, 2).id();
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        let before = (life(&runner, P0), life(&runner, P1));
        cast_until_resolved(&mut runner, murder, &[victim]);
        assert_eq!(trigger_instances(runner.state()), usize::from(initial == 3));
        if remove_counters {
            give_priority(&mut runner, P0);
            runner
                .activate(hexmage, 0)
                .target_object(observer)
                .stop_at_optional()
                .resolve();
            assert_eq!(runner.state().objects[&hexmage].zone, Zone::Graveyard);
            assert!(runner.state().objects[&observer]
                .counters(Reader::Outside)
                .is_empty());
        }
        drain_to_optional_or_priority(&mut runner);
        if initial == 3 && !remove_counters {
            let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
                panic!("Bloodchief must offer the qualified optional instruction");
            };
            assert_eq!(player, P0);
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .unwrap();
            drain_to_optional_or_priority(&mut runner);
        }
        // CR 603.4: intervening-if must hold at publication and resolution.
        assert_settled(&runner);
        assert_eq!(
            (life(&runner, P0) - before.0, life(&runner, P1) - before.1),
            if initial == 3 && !remove_counters && accept {
                (2, -2)
            } else {
                (0, 0)
            }
        );
    }
}

/// V10o: the same union grants only the discarded creature, never a battlefield
/// death. The library positive above independently reaches the other union arm.
#[test]
fn v10o_oglor_hand_union_and_battlefield_negative() {
    for discard in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = s
            .add_creature_from_oracle(P0, "Oglor, Devoted Assistant", 1, 1, OGLOR)
            .id();
        let held = s.add_card_to_hand(P0, "Held creature");
        let land = s.add_card_to_hand(P0, "Held land");
        let unrelated = s.add_creature_to_graveyard(P0, "Unrelated", 2, 2).id();
        let battlefield = s.add_creature(P0, "Dying creature", 2, 2).id();
        let rot = s
            .add_spell_to_hand_from_oracle(
                P1,
                "Mind Rot",
                false,
                "Target player discards two cards.",
            )
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        // Fixture begins in P1's main phase so its actual Mind Rot is legal.
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        stage_library_creature(&mut runner, held);
        let held_land = runner.state_mut().objects.get_mut(&land).unwrap();
        held_land.card_types.core_types = vec![CoreType::Land];
        held_land.base_card_types = held_land.card_types.clone();
        assert_settled(&runner);
        if discard {
            give_priority(&mut runner, P1);
            runner
                .cast(rot)
                .target_player(P0)
                .discard(&[held, land])
                .commit();
            finish_spell(&mut runner, rot);
        } else {
            cast_until_resolved(&mut runner, murder, &[battlefield]);
        }
        assert_eq!(trigger_instances(runner.state()), usize::from(discard));
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        let recipient = if discard { held } else { battlefield };
        assert_eq!(
            runner.state().objects[&recipient].perpetual_mods.len(),
            usize::from(discard)
        );
        assert_eq!(
            runner.state().objects[&recipient]
                .base_trigger_definitions
                .len(),
            usize::from(discard)
        );
        for id in [land, observer, unrelated] {
            assert!(runner.state().objects[&id].perpetual_mods.is_empty());
        }
    }
}

/// V4: a returned token leaves no discardable card in an otherwise empty hand.
#[test]
fn v4_warped_devotion_empty_hand_token_return_settles() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_enchantment_from_oracle(P0, "Warped Devotion", WARPED);
    let alarm = s
        .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, ALARM)
        .id();
    let bounce = s
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .id();
    let mut runner = s.build();
    cast_until_resolved(&mut runner, alarm, &[]);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert!(runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P1)
        .unwrap()
        .hand
        .is_empty());
    let token = runner
        .state()
        .objects
        .values()
        .find(|o| o.is_token && o.name == "Soldier Token")
        .unwrap()
        .id;
    cast_until_resolved(&mut runner, bounce, &[token]);
    assert_eq!(trigger_instances(runner.state()), 1);
    assert!(!runner.state().objects.contains_key(&token));
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert!(runner
        .state()
        .players
        .iter()
        .find(|p| p.id == P1)
        .unwrap()
        .hand
        .is_empty());
    // The printed-card chooser/selected-discard positive is V4 above.
}

/// V1: optional declines and a response removing the first graveyard incarnation.
#[test]
fn v1_self_optional_declines_and_missing_zodiac_do_not_return() {
    for (name, text, keywords, exile) in [
        ("Zodiac Dragon", ZODIAC, &[][..], false),
        (
            "Guan Yu, Sainted Warrior",
            GUAN_YU,
            &["Horsemanship"][..],
            false,
        ),
        ("Zodiac Dragon", ZODIAC, &[][..], true),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature(P0, name, 8, 8)
            .from_oracle_text_with_keywords(keywords, text)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let crypt = s
            .add_artifact_from_oracle(
                P0,
                "Tormod's Crypt",
                "{T}, Sacrifice this artifact: Exile target player's graveyard.",
            )
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        cast_until_resolved(&mut runner, murder, &[source]);
        assert_eq!(trigger_instances(runner.state()), 1);
        if exile {
            give_priority(&mut runner, P0);
            runner
                .activate(crypt, 0)
                .target_player(P0)
                .stop_at_optional()
                .resolve();
            assert_eq!(runner.state().objects[&source].zone, Zone::Exile);
        } else {
            drain_to_optional_or_priority(&mut runner);
        }
        let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
            panic!("self-return must offer its optional choice");
        };
        assert_eq!(player, P0);
        runner
            .act(GameAction::DecideOptionalEffect { accept: exile })
            .unwrap();
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        // CR 603.6 + CR 400.7e: the queued return cannot fetch it from exile.
        assert_eq!(
            runner.state().objects[&source].zone,
            if exile { Zone::Exile } else { Zone::Graveyard }
        );
    }
    // Owned acceptance and exact-source/non-source identity are exercised by V1.
}

/// V3: captured ability control survives a real control-changing response;
/// decline and inability to pay leave no suspended draw.
#[test]
fn v3_aethermage_decline_no_mana_and_captured_controller() {
    const AGGRESSION: &str = "({R/P} can be paid with either {R} or 2 life.)\nGain control of target creature an opponent controls until end of turn. Untap that creature. It gains haste until end of turn.";
    // CR 118.3 + CR 608.2d: the unfunded `(false, …)` leg is the suppression
    // pin, not a prompt leg — an unfunded {1} offer is never made, so the
    // shared prompt block below would panic at "must offer its optional
    // cost". It lives in its own block after the loop.
    for (mana, accept, steal) in [(true, true, true), (true, false, false)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature_from_oracle(P0, "Azorius Aethermage", 1, 1, AETHERMAGE)
            .id();
        let victim = s.add_creature(P0, "Returned creature", 2, 2).id();
        let bounce = s
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .id();
        let theft = s
            .add_spell_to_hand_from_oracle(P1, "Act of Aggression", true, AGGRESSION)
            .id();
        let drawn = s.add_card_to_library_top(P0, "Drawn card");
        if mana {
            s.with_mana_pool(
                P0,
                vec![ManaUnit::new(ManaType::Colorless, source, false, vec![])],
            );
        }
        let mut runner = s.build();
        assert_settled(&runner);
        cast_until_resolved(&mut runner, bounce, &[victim]);
        assert_eq!(trigger_instances(runner.state()), 1);
        if steal {
            cast_until_resolved(&mut runner, theft, &[source]);
            assert_eq!(runner.state().objects[&source].controller, P1);
            assert_eq!(trigger_instances(runner.state()), 1);
        }
        drain_to_optional_or_priority(&mut runner);
        let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
            panic!("Aethermage must offer its optional cost");
        };
        assert_eq!(player, P0);
        assert_eq!(
            runner
                .state()
                .players
                .iter()
                .find(|p| p.id == P0)
                .unwrap()
                .mana_pool
                .total(),
            usize::from(mana)
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .unwrap();
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        // CR 118.3 + CR 118.12: attempted acceptance cannot pay absent mana,
        // so "If you do" must not draw or leave a suspended continuation.
        assert_eq!(
            runner.state().objects[&drawn].zone,
            if accept && mana {
                Zone::Hand
            } else {
                Zone::Library
            }
        );
        assert_eq!(
            runner
                .state()
                .players
                .iter()
                .find(|p| p.id == P0)
                .unwrap()
                .mana_pool
                .total(),
            usize::from(mana && !accept)
        );
    }

    // CR 118.3 + CR 608.2d SUPPRESSION PIN: with no mana the {1} offer is
    // never made — no prompt, no draw, an empty pool, and a settled game.
    // (The `(true, false)` funded-decline leg above proves the suppression
    // tracks the payer's poverty, not a dead offer path: prompted there,
    // silent here.)
    {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let _source = s
            .add_creature_from_oracle(P0, "Azorius Aethermage", 1, 1, AETHERMAGE)
            .id();
        let victim = s.add_creature(P0, "Returned creature", 2, 2).id();
        let bounce = s
            .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
            .id();
        let drawn = s.add_card_to_library_top(P0, "Drawn card");
        let mut runner = s.build();
        assert_settled(&runner);
        cast_until_resolved(&mut runner, bounce, &[victim]);
        assert_eq!(trigger_instances(runner.state()), 1);
        drain_to_optional_or_priority(&mut runner);
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "an unfunded {{1}} offer is never made, got {:?}",
            runner.state().waiting_for
        );
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&drawn].zone,
            Zone::Library,
            "no draw without the offer"
        );
        assert_eq!(
            runner
                .state()
                .players
                .iter()
                .find(|p| p.id == P0)
                .unwrap()
                .mana_pool
                .total(),
            0
        );
    }
}

/// V7p: destination owner never replaces Prince's printed opponent-controller
/// restriction. The qualifying sibling completes the actual unless choice.
#[test]
fn v7p_prince_rejects_own_controlled_opponent_owned_death() {
    for qualifies in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.add_creature_from_oracle(P0, "Prince of Thralls", 7, 7, PRINCE);
        let controller = if qualifies { P1 } else { P0 };
        let victim = s
            .add_creature(P1, "Independent owner", 2, 2)
            .controlled_by(controller)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().objects[&victim].owner,
                runner.state().objects[&victim].controller
            ),
            (P1, controller)
        );
        cast_until_resolved(&mut runner, murder, &[victim]);
        assert_eq!(trigger_instances(runner.state()), usize::from(qualifies));
        if qualifies {
            for _ in 0..8 {
                if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                    break;
                }
                runner.act(GameAction::PassPriority).unwrap();
            }
            let WaitingFor::UnlessPayment { player, .. } = runner.state().waiting_for else {
                panic!("Prince payment required");
            };
            assert_eq!(player, P1);
            runner
                .act(GameAction::PayUnlessCost { pay: false })
                .unwrap();
        }
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&victim].zone,
            if qualifies {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(runner.state().objects[&victim].owner, P1);
    }
}

/// Optional Quest counter placement may be declined without a continuation.
#[test]
fn v5_quest_counter_accept_and_decline() {
    for accept in [true, false] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let observer = s
            .add_enchantment_from_oracle(P0, "Quest for Ancient Secrets", QUEST)
            .id();
        let victim = s.add_creature(P0, "Qualifying card", 2, 2).id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        cast_until_resolved(&mut runner, murder, &[victim]);
        assert_eq!(trigger_instances(runner.state()), 1);
        drain_to_optional_or_priority(&mut runner);
        let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
            panic!("Quest must offer a counter");
        };
        assert_eq!(player, P0);
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .unwrap();
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&observer]
                .counters(Reader::Outside)
                .get(&CounterType::Generic("quest".into()))
                .copied()
                .unwrap_or(0),
            u32::from(accept)
        );
    }
}

/// V1: leaving and returning to the same graveyard cannot substitute a later
/// incarnation for the original event's arrival object.
#[test]
fn v1_zodiac_cannot_return_a_later_graveyard_incarnation() {
    for replace_incarnation in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let source = s
            .add_creature_from_oracle(P0, "Zodiac Dragon", 8, 8, ZODIAC)
            .id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let reanimate = s.add_spell_to_hand_from_oracle(P0, "Shallow Grave", true,
            "Return the top creature card of your graveyard to the battlefield. That creature gains haste until end of turn. Exile it at the beginning of the next end step.").id();
        let second_murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        let mut runner = s.build();
        assert_settled(&runner);
        cast_until_resolved(&mut runner, murder, &[source]);
        assert_eq!(trigger_instances(runner.state()), 1);
        let arrival = runner.state().objects[&source].incarnation;
        if replace_incarnation {
            cast_until_resolved(&mut runner, reanimate, &[]);
            assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
            assert_ne!(runner.state().objects[&source].incarnation, arrival);
            assert_eq!(trigger_instances(runner.state()), 1);
            cast_until_resolved(&mut runner, second_murder, &[source]);
            assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
            assert_ne!(runner.state().objects[&source].incarnation, arrival);
            assert_eq!(trigger_instances(runner.state()), 2);
            drain_to_optional_or_priority(&mut runner);
            let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
                panic!("new incarnation's trigger must offer its own return");
            };
            assert_eq!(player, P0);
            runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .unwrap();
        }
        drain_to_optional_or_priority(&mut runner);
        accept_optional(&mut runner, P0);
        assert_settled(&runner);
        // CR 400.7 + CR 400.7e + CR 603.6: the first arrival can be found,
        // but a later incarnation in that same destination cannot be returned.
        assert_eq!(
            runner.state().objects[&source].zone,
            if replace_incarnation {
                Zone::Graveyard
            } else {
                Zone::Hand
            }
        );
    }
}

fn assert_typed_subject(
    subject: &Option<TargetFilter>,
    types: &[TypeFilter],
    owner: Option<ControllerRef>,
) {
    let Some(TargetFilter::Typed(typed)) = subject else {
        panic!("expected a typed subject, got {subject:?}");
    };
    for ty in types {
        assert!(
            typed.type_filters.iter().any(|actual| match (actual, ty) {
                (TypeFilter::Subtype(actual), TypeFilter::Subtype(expected)) => {
                    actual.eq_ignore_ascii_case(expected)
                }
                _ => actual == ty,
            }),
            "{ty:?}: {typed:?}"
        );
    }
    assert_eq!(typed.controller, None, "no destination-derived controller");
    let owners: Vec<_> = typed
        .properties
        .iter()
        .filter_map(|prop| match prop {
            FilterProp::Owned { controller } => Some(controller.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(owners, owner.into_iter().collect::<Vec<_>>());
}

fn assert_owner_loss_body(trigger: &TriggerDefinition) {
    let execute = trigger.execute.as_deref().expect("executable trigger body");
    assert_eq!(
        execute.effect.as_ref(),
        &Effect::LoseLife {
            amount: QuantityExpr::Fixed { value: 1 },
            target: Some(TargetFilter::ParentTargetOwner),
        }
    );
}

/// S2 SHAPE (synthetic): Oglor's union and Patron's owner anaphor compose.
/// CR 400.3 + CR 608.2c: accepted complete heads bind the destination owner.
#[test]
fn s2_shared_union_heads_preserve_acceptance_and_owner_binding() {
    for (oracle, owner, batched) in [
        (
            "Whenever a creature card is put into an opponent's graveyard from their library or hand, that player loses 1 life.",
            Some(ControllerRef::Opponent),
            false,
        ),
        (
            "Whenever a creature card is put into a player's graveyard from a library or hand, that player loses 1 life.",
            None,
            false,
        ),
        (
            "Whenever one or more creature cards are put into an opponent's graveyard from an opponent's library or hand, that player loses 1 life.",
            Some(ControllerRef::Opponent),
            true,
        ),
    ] {
        let parsed = parse_oracle_text(oracle, "Synthetic union observer", &[], &[], &[]);
        assert_eq!(parsed.triggers.len(), 1, "{parsed:?}");
        let trigger = &parsed.triggers[0];
        assert_eq!(
            trigger.mode,
            if batched { TriggerMode::ChangesZoneAll } else { TriggerMode::ChangesZone }
        );
        assert_eq!(trigger.batched, batched);
        assert_eq!(trigger.origin, None);
        assert_eq!(trigger.origin_zones, vec![Zone::Library, Zone::Hand]);
        assert_eq!(trigger.destination, Some(Zone::Graveyard));
        assert_typed_subject(&trigger.valid_card, &[TypeFilter::Creature, TypeFilter::Card], owner);
        assert_owner_loss_body(trigger);
    }
    for oracle in [
        "Whenever a creature card is put into your graveyard from an opponent's library or hand, that player loses 1 life.",
        "Whenever a creature card is put into an opponent's graveyard from your library or their hand, that player loses 1 life.",
        "Whenever a creature card is put into a player's graveyard from their library or hand, that player loses 1 life.",
        "Whenever a creature card is put into an opponent's graveyard from their library or hand with a leftover tail, that player loses 1 life.",
    ] {
        let parsed = parse_oracle_text(oracle, "Synthetic inconsistent union", &[], &[], &[]);
        assert_eq!(parsed.triggers.len(), 1, "{parsed:?}");
        assert!(matches!(parsed.triggers[0].mode, TriggerMode::Unknown(_)), "{parsed:?}");
    }
    for oracle in [
        "Whenever a creature card is put into your graveyard from your library or hand, that player loses 1 life.",
        "Whenever a creature card is put into a graveyard from a library or hand, that player loses 1 life.",
    ] {
        let parsed = parse_oracle_text(oracle, "Synthetic no third-person antecedent", &[], &[], &[]);
        let trigger = &parsed.triggers[0];
        assert_eq!(trigger.mode, TriggerMode::ChangesZone);
        let Effect::LoseLife { target, .. } = trigger.execute.as_ref().unwrap().effect.as_ref() else {
            panic!("expected executable life loss: {trigger:?}");
        };
        assert_ne!(target.as_ref(), Some(&TargetFilter::ParentTargetOwner));
    }
}

/// S2r SHAPE is deliberately separate from the public-action recipient witness.
#[test]
fn s2r_union_owner_observer_shape() {
    let parsed = parse_oracle_text(
        UNION_OWNER_OBSERVER,
        "Synthetic union owner observer",
        &[],
        &[],
        &[],
    );
    assert_eq!(parsed.triggers.len(), 1);
    let trigger = &parsed.triggers[0];
    assert_eq!(trigger.mode, TriggerMode::ChangesZone);
    assert_eq!(trigger.origin, None);
    assert_eq!(trigger.origin_zones, vec![Zone::Battlefield, Zone::Library]);
    assert_eq!(trigger.destination, Some(Zone::Graveyard));
    assert_typed_subject(
        &trigger.valid_card,
        &[TypeFilter::Creature, TypeFilter::Card],
        None,
    );
    assert_owner_loss_body(trigger);
}

/// S2r synthetic runtime: nearest printed Oglor supplies the union and Patron
/// supplies "that player loses 1 life"; no printed exact third-person union exists.
#[test]
fn s2r_union_owner_binding_uses_destination_owner_not_departure_controller() {
    let p2 = PlayerId(2);
    for origin in [Zone::Battlefield, Zone::Library, Zone::Hand] {
        let mut s = GameScenario::new_n_player(3, 7);
        s.at_phase(Phase::PreCombatMain);
        let observer = s
            .add_enchantment_from_oracle(P0, "Synthetic union owner observer", UNION_OWNER_OBSERVER)
            .id();
        let victim = match origin {
            Zone::Battlefield => s
                .add_creature(P1, "Borrowed creature", 2, 2)
                .controlled_by(p2)
                .id(),
            Zone::Library => s.add_card_to_library_top(P1, "Milled creature"),
            Zone::Hand => s.add_card_to_hand(P1, "Discarded creature"),
            _ => unreachable!(),
        };
        let companion = match origin {
            Zone::Library => Some(s.add_land_to_library_top(P1, "Milled land").id()),
            Zone::Hand => Some(s.add_card_to_hand(P1, "Discarded land")),
            _ => None,
        };
        let murder = s
            .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
            .id();
        let rot = s
            .add_spell_to_hand_from_oracle(
                P0,
                "Mind Rot",
                false,
                "Target player discards two cards.",
            )
            .id();
        let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
        );
        let mut runner = s.build();
        if origin != Zone::Battlefield {
            stage_library_creature(&mut runner, victim);
        }
        if origin == Zone::Hand {
            let land = runner
                .state_mut()
                .objects
                .get_mut(&companion.unwrap())
                .unwrap();
            land.card_types.core_types = vec![CoreType::Land];
            land.base_card_types = land.card_types.clone();
        }
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&observer].controller, P0);
        let before = (life(&runner, P0), life(&runner, P1), life(&runner, p2));
        match origin {
            Zone::Battlefield => {
                assert_eq!(
                    (
                        runner.state().objects[&victim].owner,
                        runner.state().objects[&victim].controller
                    ),
                    (P1, p2)
                );
                cast_until_resolved(&mut runner, murder, &[victim]);
            }
            Zone::Library => activate_millstone_until_resolved(&mut runner, stone, P1),
            Zone::Hand => cast_player_until_resolved(&mut runner, rot, P1),
            _ => unreachable!(),
        }
        assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&victim].owner, P1);
        if let Some(companion) = companion {
            assert_eq!(runner.state().objects[&companion].zone, Zone::Graveyard);
        }
        let qualifies = origin != Zone::Hand;
        assert_eq!(
            trigger_instances(runner.state()),
            usize::from(qualifies),
            "{origin:?}"
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        // CR 400.3 + CR 608.2c: "that player" is P1, not event controller P2.
        assert_eq!(
            (
                life(&runner, P0) - before.0,
                life(&runner, P1) - before.1,
                life(&runner, p2) - before.2
            ),
            (0, if qualifies { -1 } else { 0 }, 0),
            "{origin:?}"
        );
    }
}

fn assert_exclusion_subject(trigger: &TriggerDefinition, mode: TriggerMode) {
    assert_eq!(trigger.mode, mode);
    assert_eq!(trigger.batched, mode == TriggerMode::ChangesZoneAll);
    assert_eq!(trigger.valid_card, None);
    assert_eq!(trigger.zone_change_clauses.len(), 1);
    let clause = &trigger.zone_change_clauses[0];
    assert_eq!(
        clause.origin,
        OriginConstraint::NotEquals(Zone::Battlefield)
    );
    assert_eq!(clause.destination, Some(Zone::Graveyard));
    assert_typed_subject(
        &clause.valid_card,
        &[
            TypeFilter::Permanent,
            TypeFilter::Subtype("lhurgoyf".into()),
            TypeFilter::Card,
        ],
        Some(ControllerRef::You),
    );
}

/// V12 SHAPE: inspect Disa's first ability, not its unrelated combat-token body.
#[test]
fn v12_disa_singular_exclusion_preserves_complete_subject() {
    let parsed = parse_oracle_text(DISA, "Disa the Restless", &[], &[], &[]);
    assert_eq!(parsed.triggers.len(), 2, "complete Oracle text: {parsed:?}");
    let trigger = &parsed.triggers[0];
    assert_exclusion_subject(trigger, TriggerMode::ChangesZone);
    assert!(
        matches!(
            trigger.execute.as_ref().unwrap().effect.as_ref(),
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                target: TargetFilter::TriggeringSource,
                ..
            }
        ),
        "{trigger:?}"
    );
}

/// SHAPE: synthetic strict failures; nearest printed texts are Syr Konrad's Squire
/// (disjunctive self exclusion), Narcomoeba (self library-to-graveyard), and
/// Stormfront Riders (mixed self/other battlefield-to-hand).
/// CR 603.2 + CR 603.6c: matching destination events must trigger; "from anywhere"
/// is not a leaves-the-battlefield trigger. Do not advertise a dead self head.
#[test]
fn v12_synthetic_self_exclusion_fails_closed_without_rejecting_disa() {
    let control = parse_oracle_text(DISA, "Disa the Restless", &[], &[], &[]);
    assert_eq!(control.triggers.len(), 2);
    assert_exclusion_subject(&control.triggers[0], TriggerMode::ChangesZone);

    let riders = parse_oracle_text(RIDERS, "Stormfront Riders", &["Flying".into()], &[], &[]);
    assert_eq!(riders.triggers.len(), 2, "{riders:?}");
    let returned = &riders.triggers[1];
    assert_eq!(returned.mode, TriggerMode::ChangesZone, "{returned:?}");
    assert_eq!(returned.origin, Some(Zone::Battlefield));
    assert_eq!(returned.destination, Some(Zone::Hand));
    assert!(returned.execute.is_some(), "{returned:?}");
    assert!(
        matches!(returned.valid_card, Some(TargetFilter::Or { .. })),
        "the supported control must retain its mixed subject: {returned:?}"
    );

    for text in [
        "When this card is put into your graveyard from anywhere other than the battlefield, you gain 2 life.",
        "When this card or another creature card is put into your graveyard from anywhere other than the battlefield, you gain 2 life.",
    ] {
        let parsed = parse_oracle_text(
            text,
            "Synthetic self exclusion observer",
            &[],
            &[],
            &[],
        );
        assert_eq!(parsed.triggers.len(), 1, "{text}: {parsed:?}");
        assert!(
            matches!(parsed.triggers[0].mode, TriggerMode::Unknown(_)),
            "unsupported self source admission must fail closed: {text}: {parsed:?}"
        );
    }
}

/// SHAPE (synthetic): Narcomoeba supplies self graveyard arrival and Stormfront
/// Riders supplies the mixed subject. Oglor supplies the inclusion union.
/// CR 603.2: preserve base acceptance for mixed-self inclusion heads.
#[test]
fn v12_synthetic_mixed_inclusions_preserve_base_acceptance() {
    // These mixed-self origins were accepted at base. Their self branch's
    // runtime admission is pre-existing and deliberately outside this fix.
    for origin in ["anywhere", "your library or hand"] {
        let oracle = format!("When this card or another creature card is put into your graveyard from {origin}, you gain 2 life.");
        let parsed =
            parse_oracle_text(&oracle, "Synthetic mixed inclusion observer", &[], &[], &[]);
        assert_eq!(parsed.triggers.len(), 1, "{oracle}: {parsed:?}");
        let trigger = &parsed.triggers[0];
        assert_eq!(
            trigger.mode,
            TriggerMode::ChangesZone,
            "{oracle}: {trigger:?}"
        );
        assert_eq!(trigger.destination, Some(Zone::Graveyard));
        assert!(trigger.execute.is_some(), "{oracle}: {trigger:?}");
    }
}

/// V12: full-Oracle Disa returns only the owned Lhurgoyf card that was milled.
/// CR 400.7e + CR 110.2a: find that arrival object and put it under P0's control.
#[test]
fn v12_disa_mill_returns_only_owned_lhurgoyf_and_excludes_battlefield() {
    for (owner, lhurgoyf, origin) in [
        (P0, true, Zone::Library),
        (P1, true, Zone::Library),
        (P0, false, Zone::Library),
        (P0, true, Zone::Battlefield),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.add_creature_from_oracle(P0, "Disa the Restless", 5, 6, DISA);
        let unrelated = s
            .add_creature_to_graveyard(P0, "Unrelated Lhurgoyf", 2, 2)
            .with_subtypes(vec!["Lhurgoyf"])
            .id();
        let victim = if origin == Zone::Battlefield {
            s.add_creature(owner, "Moved Lhurgoyf", 2, 2)
                .with_subtypes(vec!["Lhurgoyf"])
                .id()
        } else {
            s.add_card_to_library_top(owner, "Moved creature")
        };
        let land = s.add_land_to_library_top(owner, "Milled land").id();
        let stone = s.add_artifact_from_oracle(P0, "Millstone", MILLSTONE).id();
        let murder = s
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .id();
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, stone, false, vec![]); 2],
        );
        let mut runner = s.build();
        if origin == Zone::Library {
            stage_library_creature(&mut runner, victim);
            let object = runner.state_mut().objects.get_mut(&victim).unwrap();
            object.set_power(Some(2));
            object.set_toughness(Some(2));
            object.set_copiable_base_power(Some(2));
            object.set_copiable_base_toughness(Some(2));
            if lhurgoyf {
                let object = runner.state_mut().objects.get_mut(&victim).unwrap();
                object.card_types.subtypes.push("Lhurgoyf".into());
                object.base_card_types = object.card_types.clone();
            }
        }
        assert_settled(&runner);
        if origin == Zone::Library {
            activate_millstone_until_resolved(&mut runner, stone, owner);
            assert_eq!(runner.state().objects[&land].zone, Zone::Graveyard);
        } else {
            cast_until_resolved(&mut runner, murder, &[victim]);
        }
        assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&victim].owner, owner);
        let qualifies = owner == P0 && lhurgoyf && origin == Zone::Library;
        // CR 603.2 + CR 603.6c: exactly the non-battlefield owned subject qualifies.
        assert_eq!(
            trigger_instances(runner.state()),
            usize::from(qualifies),
            "{owner:?}/{lhurgoyf}/{origin:?}"
        );
        drain_to_optional_or_priority(&mut runner);
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&victim].zone,
            if qualifies {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        if qualifies {
            assert_eq!(runner.state().objects[&victim].controller, P0);
        }
        assert_eq!(runner.state().objects[&unrelated].zone, Zone::Graveyard);
        if origin == Zone::Library {
            assert_eq!(runner.state().objects[&land].zone, Zone::Graveyard);
        }
    }
}

fn assert_infestation_count(runner: &GameRunner, infestation: ObjectId) {
    let source = &runner.state().objects[&infestation];
    let key = source.trigger_definition_ref(&source.trigger_definitions[1]);
    assert_eq!(
        runner.state().trigger_fire_counts_this_turn.get(&key),
        Some(&1)
    );
}

fn resolve_infestation_trigger(runner: &mut GameRunner, infestation: ObjectId) {
    // CR 603.3 + CR 603.3a: one trigger on the stack under the source controller.
    assert_eq!(trigger_instances(runner.state()), 1);
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(entry.source_id, infestation);
    assert_eq!(entry.controller, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner.resolve_top();
}

fn assert_insects(runner: &GameRunner, expected: usize) {
    use engine::types::mana::ManaColor;

    assert_settled(runner);
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|o| o.is_token)
        .collect();
    assert_eq!(tokens.len(), expected);
    // CR 111.2 + CR 111.3: the creator controls each token with the specified characteristics.
    for token in tokens {
        assert_eq!(token.controller, P0);
        assert_eq!(token.card_types.core_types, [CoreType::Creature]);
        assert_eq!(token.card_types.subtypes, ["Insect"]);
        assert_eq!(token.effective_colors(), [ManaColor::Green]);
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(1), Some(1))
        );
    }
}

#[test]
fn crawling_infestation_only_once_on_each_own_turn() {
    let db = shared_card_db().expect("integration card database");
    for accept in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::End);
        let infestation = scenario.add_real_card(P0, "Crawling Infestation", Zone::Battlefield, db);
        let wrong_owner = scenario.add_real_card(P0, "Millstone", Zone::Battlefield, db);
        let first = scenario.add_real_card(P0, "Millstone", Zone::Battlefield, db);
        let second = scenario.add_real_card(P0, "Millstone", Zone::Battlefield, db);
        let opposing = scenario.add_real_card(P1, "Millstone", Zone::Battlefield, db);
        for _ in 0..8 {
            scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        }
        for _ in 0..3 {
            scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
        }
        let mut runner = scenario.build();
        assert_eq!(runner.state().active_player, P0);
        add_mana(&mut runner, P0, ManaType::Colorless, 6);

        // CR 400.3 + CR 109.5: milling P1 cannot spend P0's trigger.
        activate_millstone_until_resolved(&mut runner, wrong_owner, P1);
        assert_eq!(runner.state().graveyard_of(P1).len(), 2);
        assert!(runner.state().graveyard_of(P0).is_empty());
        assert_insects(&runner, 0);

        // CR 603.2c: both creature cards arrive in one “one or more” event.
        activate_millstone_until_resolved(&mut runner, first, P0);
        assert_eq!(runner.state().graveyard_of(P0).len(), 2);
        assert_infestation_count(&runner, infestation);
        resolve_infestation_trigger(&mut runner, infestation);
        assert_insects(&runner, 1);

        // A separate batch on the same turn hits the printed trigger limit.
        activate_millstone_until_resolved(&mut runner, second, P0);
        assert_eq!(runner.state().graveyard_of(P0).len(), 4);
        assert_infestation_count(&runner, infestation);
        assert_insects(&runner, 1);

        // CR 603.2: even with a fresh limit, P1's turn fails the event condition.
        runner.advance_to_upkeep();
        assert_eq!(runner.state().active_player, P1);
        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert_settled(&runner);
        assert!(runner.state().trigger_fire_counts_this_turn.is_empty());
        add_mana(&mut runner, P1, ManaType::Colorless, 2);
        activate_millstone_until_resolved(&mut runner, opposing, P0);
        assert!(runner.state().trigger_fire_counts_this_turn.is_empty());
        assert_eq!(runner.state().graveyard_of(P0).len(), 6);
        assert_insects(&runner, 1);

        for _ in 0..32 {
            if runner.state().active_player == P0 {
                break;
            }
            let action = match &runner.state().waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                },
                other => panic!("unexpected prompt on opponent's turn: {other:?}"),
            };
            runner.act(action).expect("advance to next upkeep");
        }
        // CR 603.2b + CR 603.5: the upkeep trigger offers the mill on resolution.
        assert_eq!(runner.state().active_player, P0);
        assert_eq!(runner.state().phase, Phase::Upkeep);
        resolve_infestation_trigger(&mut runner, infestation);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == infestation
        ));
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .expect("answer the upkeep mill");
        if accept {
            assert_eq!(runner.state().graveyard_of(P0).len(), 8);
            resolve_infestation_trigger(&mut runner, infestation);
            assert_insects(&runner, 2);
        } else {
            assert_eq!(runner.state().graveyard_of(P0).len(), 6);
            assert_insects(&runner, 1);
        }
    }
}

#[test]
fn crawling_infestation_must_survive_to_see_its_controllers_creature_die() {
    let db = shared_card_db().expect("integration card database");
    for (spell, survives) in [("Fumigate", true), ("Planar Cleansing", false)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let infestation = scenario.add_real_card(P1, "Crawling Infestation", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let wipe = scenario.add_real_card(P0, spell, Zone::Hand, db);
        let mut runner = scenario.build();
        // CR 109.5: “your” refers to P0 even though P1 owns the enchantment.
        let source = runner.state_mut().objects.get_mut(&infestation).unwrap();
        source.controller = P0;
        source.base_controller = Some(P0);
        assert_eq!(source.owner, P1);
        assert_eq!(runner.state().active_player, P0);
        add_mana(&mut runner, P0, ManaType::White, 6);
        cast_until_resolved(&mut runner, wipe, &[]);
        // CR 400.3: each destroyed permanent goes to its owner's graveyard.
        assert!(runner.state().graveyard_of(P0).contains(&bears));
        assert!(runner.state().graveyard_of(P0).contains(&wipe));
        // CR 603.6c + CR 603.10: “from anywhere” checks after the destruction.
        if survives {
            assert!(runner.state().battlefield.contains(&infestation));
            resolve_infestation_trigger(&mut runner, infestation);
            assert_insects(&runner, 1);
        } else {
            assert!(runner.state().graveyard_of(P1).contains(&infestation));
            assert_insects(&runner, 0);
        }
    }
}

#[test]
fn crawling_infestation_rechecks_animated_land_in_the_graveyard() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let infestation = scenario.add_real_card(P0, "Crawling Infestation", Zone::Battlefield, db);
    let land = scenario.add_real_card(P0, "Mutavault", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Fumigate", Zone::Hand, db);
    let stone = scenario.add_real_card(P0, "Millstone", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    }
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Colorless, 1);
    runner.activate(land, 1).resolve();
    assert_settled(&runner);
    assert!(runner.state().objects[&land]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    add_mana(&mut runner, P0, ManaType::White, 5);
    cast_until_resolved(&mut runner, spell, &[]);
    assert!(runner.state().graveyard_of(P0).contains(&land));
    assert_eq!(
        runner.state().objects[&land].card_types.core_types,
        [CoreType::Land]
    );
    assert!(runner.state().battlefield.contains(&infestation));
    assert_eq!(
        trigger_instances(runner.state()),
        0,
        "Mutavault is a land card in the graveyard, stack {:?}",
        runner.stack_names()
    );
    assert_insects(&runner, 0);
    add_mana(&mut runner, P0, ManaType::Colorless, 2);
    activate_millstone_until_resolved(&mut runner, stone, P0);
    resolve_infestation_trigger(&mut runner, infestation);
    assert_insects(&runner, 1);
}

#[test]
fn crawling_infestation_sees_the_front_face_of_a_destroyed_mdfc_land() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let infestation = scenario.add_real_card(P0, "Crawling Infestation", Zone::Battlefield, db);
    let mammoth = scenario.add_real_card(P0, "Kazandu Mammoth", Zone::Hand, db);
    let rain = scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db);
    let mut runner = scenario.build();
    // CR 712.9 + CR 712.6e: play the land face.
    let card_id = runner.state().objects[&mammoth].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: mammoth,
            card_id,
        })
        .expect("play Kazandu Valley");
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&mammoth].card_types.core_types,
        [CoreType::Land]
    );
    add_mana(&mut runner, P0, ManaType::Red, 3);
    cast_until_resolved(&mut runner, rain, &[mammoth]);
    // CR 712.6a: the graveyard sees only the front face.
    assert!(runner.state().graveyard_of(P0).contains(&mammoth));
    assert_eq!(
        runner.state().objects[&mammoth].card_types.core_types,
        [CoreType::Creature]
    );
    resolve_infestation_trigger(&mut runner, infestation);
    assert_insects(&runner, 1);
}

// CR 603.3a + CR 603.3b: verify the source multiset at ordering and publication.
fn assert_teysa_triggers(runner: &mut GameRunner, expected: &[ObjectId]) {
    assert_teysa_triggers_with_rotation(runner, expected, 0);
}

fn assert_teysa_triggers_with_rotation(
    runner: &mut GameRunner,
    expected: &[ObjectId],
    rotation: usize,
) {
    let check = |mut sources: Vec<ObjectId>| {
        let mut wanted = expected.to_vec();
        sources.sort_unstable();
        wanted.sort_unstable();
        assert_eq!(sources, wanted);
    };
    if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
        assert_eq!(*player, P0);
        check(triggers.iter().map(|t| t.source_id).collect());
        let mut order: Vec<_> = (0..triggers.len()).collect();
        order.rotate_left(rotation);
        let submitted: Vec<_> = order.iter().map(|&i| triggers[i].source_id).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order Teysa triggers");
        assert!(runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .eq(submitted));
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(trigger_instances(runner.state()), expected.len());
    check(
        runner
            .state()
            .stack
            .iter()
            .map(|entry| {
                assert_eq!(entry.controller, P0);
                assert!(matches!(
                    entry.kind,
                    StackEntryKind::TriggeredAbility { .. }
                ));
                entry.source_id
            })
            .collect(),
    );
}

fn teysa_murder<const N: usize>(observers: [&str; N]) -> (GameRunner, [ObjectId; N], ObjectId) {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sources = observers.map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));
    let teysa = scenario.add_real_card(P0, "Teysa Karlov", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let stone = scenario.add_real_card(P0, "Millstone", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    }
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Black, 3);
    cast_until_resolved(&mut runner, spell, &[bears]);
    // CR 700.4 + CR 603.6c + CR 603.10a: death looks back, while a
    // "from anywhere" trigger sees the card arriving in the graveyard.
    assert!(runner.state().graveyard_of(P0).contains(&bears));
    assert!(runner.state().battlefield.contains(&teysa));
    for source in sources {
        assert!(runner.state().battlefield.contains(&source));
    }
    (runner, sources, stone)
}

#[test]
fn crawling_infestation_teysa_turn_limit() {
    let (mut runner, [infestation], stone) = teysa_murder(["Crawling Infestation"]);
    assert_eq!(trigger_instances(runner.state()), 1);
    assert_infestation_count(&runner, infestation);
    resolve_infestation_trigger(&mut runner, infestation);
    assert_insects(&runner, 1);
    let save = capture_graveyard_game(&mut runner);
    runner = restore_graveyard_game(save);
    assert_infestation_count(&runner, infestation);
    add_mana(&mut runner, P0, ManaType::Colorless, 2);
    activate_millstone_until_resolved(&mut runner, stone, P0);
    assert_eq!(runner.state().graveyard_of(P0).len(), 4);
    assert_infestation_count(&runner, infestation);
    assert_insects(&runner, 1);
}

fn resolve_teysa_trigger(runner: &mut GameRunner, source: ObjectId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let top = runner.state().stack.last().unwrap();
    assert_eq!(top.source_id, source);
    assert_eq!(top.controller, P0);
    assert!(matches!(top.kind, StackEntryKind::TriggeredAbility { .. }));
    runner.resolve_top();
}

fn resolve_sefris_venture(runner: &mut GameRunner, sefris: ObjectId) {
    use engine::game::dungeon::{dungeon_sentinel_id, DungeonId};

    resolve_teysa_trigger(runner, sefris);
    // CR 701.49a: P0 chooses a dungeon and enters its first room.
    let dungeon = DungeonId::TombOfAnnihilation;
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseDungeon { player: P0, options } if options.iter().any(|o| o.dungeon == dungeon))
    );
    runner
        .act(GameAction::ChooseDungeon { dungeon })
        .expect("enter Tomb of Annihilation");
    let progress = &runner.state().dungeon_progress[&P0];
    assert_eq!(progress.current_dungeon, Some(dungeon));
    assert_eq!(progress.current_room, 0);
    // CR 309.4c: Trapped Entry triggers separately under P0's control.
    let before = (life(runner, P0), life(runner, P1));
    resolve_teysa_trigger(runner, dungeon_sentinel_id(P0));
    assert_eq!(
        (life(runner, P0), life(runner, P1)),
        (before.0 - 1, before.1 - 1)
    );
}

#[test]
fn teysa_respects_sefris_limit_without_a_turn_window() {
    let (mut runner, [sefris], _) = teysa_murder(["Sefris of the Hidden Ways"]);
    assert_teysa_triggers(&mut runner, &[sefris]);
    resolve_sefris_venture(&mut runner, sefris);
    assert_settled(&runner);
    assert_eq!((life(&runner, P0), life(&runner, P1)), (19, 19));
}

#[test]
fn teysa_doubles_bastion_but_not_sefris_for_the_same_death() {
    let (mut runner, [bastion, sefris], _) =
        teysa_murder(["Bastion of Remembrance", "Sefris of the Hidden Ways"]);
    // CR 603.3a + CR 603.3b: P0 orders both sources' triggers.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OrderTriggers { player: P0, .. }
    ));
    // CR 603.2c + CR 603.2d + CR 101.2: only Sefris forbids an extra firing.
    assert_teysa_triggers_with_rotation(&mut runner, &[bastion, bastion, sefris], 1);
    let sources: Vec<_> = runner
        .state()
        .stack
        .iter()
        .rev()
        .map(|entry| entry.source_id)
        .collect();
    for source in sources {
        if source == sefris {
            resolve_sefris_venture(&mut runner, sefris);
        } else {
            let before = (life(&runner, P0), life(&runner, P1));
            resolve_teysa_trigger(&mut runner, bastion);
            assert_eq!(
                (life(&runner, P0), life(&runner, P1)),
                (before.0 + 1, before.1 - 1)
            );
        }
    }
    assert_settled(&runner);
    assert_eq!((life(&runner, P0), life(&runner, P1)), (21, 17));
}

#[test]
fn teysa_doubles_a_lone_first_land_death_but_respects_sand_scouts_trigger_limit() {
    let db = shared_card_db().expect("integration card database");
    for manifest in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let sensation = scenario.add_real_card(P0, "Crawling Sensation", Zone::Battlefield, db);
        let scout = scenario.add_real_card(P0, "Sand Scout", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Teysa Karlov", Zone::Battlefield, db);
        let second = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        let rain = scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db);
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
        let (first, summons) = if manifest {
            (
                scenario.add_real_card(P0, "Forest", Zone::Library, db),
                Some(scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db)),
            )
        } else {
            (
                scenario.add_real_card(P0, "Mutavault", Zone::Battlefield, db),
                None,
            )
        };
        let mut runner = scenario.build();
        if let Some(spell) = summons {
            // CR 701.40a: the face-down Forest is only a creature.
            add_mana(&mut runner, P0, ManaType::White, 2);
            cast_until_resolved(&mut runner, spell, &[]);
            assert_eq!(
                runner.state().objects[&first].card_types.core_types,
                [CoreType::Creature]
            );
        } else {
            add_mana(&mut runner, P0, ManaType::Colorless, 1);
            runner.activate(first, 1).resolve();
            assert!(runner.state().objects[&first]
                .card_types
                .core_types
                .contains(&CoreType::Creature));
        }
        assert_settled(&runner);
        add_mana(&mut runner, P0, ManaType::Black, 3);
        cast_until_resolved(&mut runner, murder, &[first]);
        // CR 700.4 + CR 603.10: a creature died and a land card arrived.
        assert!(runner.state().graveyard_of(P0).contains(&first));
        assert_eq!(
            runner.state().objects[&first].card_types.core_types,
            [CoreType::Land]
        );
        assert_teysa_triggers(&mut runner, &[sensation, sensation, scout]);
        // CR 603.2c: the first event does not debit a firing ledger.
        let source = &runner.state().objects[&sensation];
        let key = source.trigger_definition_ref(&source.trigger_definitions[1]);
        assert!(!runner.state().triggers_fired_this_turn.contains(&key));
        assert!(!runner
            .state()
            .trigger_fire_counts_this_turn
            .contains_key(&key));
        drain_to_optional_or_priority(&mut runner);
        let check_tokens = |runner: &GameRunner| {
            assert_settled(runner);
            let mut types = runner
                .state()
                .battlefield
                .iter()
                .map(|id| &runner.state().objects[id])
                .filter(|o| o.is_token)
                .map(|o| {
                    assert_eq!(o.controller, P0);
                    o.card_types.subtypes.join(" ")
                })
                .collect::<Vec<_>>();
            types.sort();
            assert_eq!(types, ["Insect", "Insect", "Sand Warrior"]);
        };
        check_tokens(&runner);
        add_mana(&mut runner, P0, ManaType::Red, 3);
        cast_until_resolved(&mut runner, rain, &[second]);
        assert!(runner.state().graveyard_of(P0).contains(&second));
        check_tokens(&runner);
    }
}

#[test]
fn crawling_infestation_ignores_a_countered_copy_then_counts_the_real_dragon() {
    use engine::types::actions::CastChoice;
    use engine::types::game_state::CastOfferKind;
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let infestation = scenario.add_real_card(P0, "Crawling Infestation", Zone::Battlefield, db);
    let garth = scenario.add_real_card(P0, "Garth One-Eye", Zone::Battlefield, db);
    let real = scenario.add_real_card(P0, "Shivan Dragon", Zone::Hand, db);
    let counters = [(); 2].map(|_| scenario.add_real_card(P1, "Counterspell", Zone::Hand, db));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_mana(&mut runner, P0, ManaType::Red, 12);
    add_mana(&mut runner, P1, ManaType::Blue, 4);
    runner
        .act(GameAction::ActivateAbility {
            source_id: garth,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Garth");
    runner.resolve_top();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::NamedChoice { player: P0, options, .. }
            if options.iter().any(|n| n == "Shivan Dragon")
    ));
    runner
        .act(GameAction::ChooseOption {
            choice: "Shivan Dragon".into(),
        })
        .expect("choose Dragon");
    let copy = runner.state().last_created_token_ids[0];
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == garth
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("cast the copy");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            player: P0,
            kind: CastOfferKind::GraveyardPaidCast { hit_card, .. },
        } if hit_card == copy
    ));
    runner
        .act(GameAction::GraveyardPaidCastChoice {
            choice: CastChoice::Cast,
        })
        .expect("take Garth offer");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ) {
        runner
            .act(GameAction::PassPriority)
            .expect("pay for the copy");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let spell = &runner.state().objects[&copy];
    assert_eq!(spell.zone, Zone::Stack);
    assert_eq!(spell.name, "Shivan Dragon");
    assert!(spell.is_copy && !spell.is_token);
    cast_until_resolved(&mut runner, counters[0], &[copy]);
    // CR 701.6a + CR 108.2: the copy reaches the graveyard without being a card.
    assert!(runner
        .state()
        .zone_changes_this_turn
        .iter()
        .any(|r| r.object_id == copy
            && r.from_zone == Some(Zone::Stack)
            && r.to_zone == Zone::Graveyard));
    assert_insects(&runner, 0);
    give_priority(&mut runner, P0);
    runner.cast(real).commit();
    cast_until_resolved(&mut runner, counters[1], &[real]);
    assert!(runner.state().graveyard_of(P0).contains(&real));
    resolve_infestation_trigger(&mut runner, infestation);
    assert_insects(&runner, 1);
}

fn capture_graveyard_game(runner: &mut GameRunner) -> serde_json::Value {
    assert_settled(runner);
    runner.state_mut().capture_rng_word_pos();
    serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap()
}

fn restore_graveyard_game(save: serde_json::Value) -> GameRunner {
    let save: PersistedGameState =
        serde_json::from_value(save).expect("current graveyard limits decode");
    let restored = save
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            engine::game::rehydrate_game_from_card_db_with_finalization(
                state,
                shared_card_db().unwrap(),
                engine::game::CardDbRehydrationFinalization::Defer,
            );
            state.rehydrate_rng();
            Ok(())
        })
        .expect("current graveyard limits restore");
    GameRunner::from_state(restored)
}

/// Supplement the live Mutavault, MDFC and Garth games with delayed
/// inspection of the original event, including before copy cessation.
#[test]
fn graveyard_arrival_uses_only_the_pinned_residence_and_requires_a_card() {
    use engine::game::game_object::ObjectIncarnationRefExt;
    use engine::game::triggers::{trigger_matcher, trigger_source_context_for_latch};
    use engine::game::zones::{create_object, move_to_zone};
    use engine::types::ability::TypedFilter;
    use engine::types::events::GameEvent;
    use engine::types::identifiers::{CardId, ObjectIncarnationRef};

    let scalar = trigger_matcher(TriggerMode::ChangesZone).unwrap();
    let grouped = trigger_matcher(TriggerMode::ChangesZoneAll).unwrap();

    for (arrived, later, copy) in [
        (CoreType::Land, CoreType::Creature, false),
        (CoreType::Creature, CoreType::Land, false),
        (CoreType::Creature, CoreType::Creature, true),
    ] {
        let mut state = GameState::new_two_player(42);
        let source = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Observer".into(),
            Zone::Battlefield,
        );
        let ctx = trigger_source_context_for_latch(&state, &state.objects[&source]);
        let from = if copy { Zone::Stack } else { Zone::Battlefield };
        let id = create_object(&mut state, CardId(2), PlayerId(0), "Subject".into(), from);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.base_card_types.core_types = vec![arrived];
        obj.card_types.core_types = vec![CoreType::Creature];
        obj.is_copy = copy;
        let mut events = Vec::new();
        move_to_zone(&mut state, id, Zone::Graveyard, &mut events);
        let event = events
            .iter()
            .find(|e| matches!(e, GameEvent::ZoneChanged {object_id,..} if *object_id == id))
            .unwrap();
        let GameEvent::ZoneChanged { record, .. } = event else {
            unreachable!()
        };
        let pin = ObjectIncarnationRef::from_object(&state.objects[&id]);
        let before = record.trigger_source_context().unwrap().identity.reference;
        assert_eq!(before.object_id, pin.object_id);
        assert_eq!(before.incarnation + 1, pin.incarnation);
        assert_eq!(state.objects[&id].card_types.core_types, [arrived]);
        assert_eq!(state.objects[&id].is_copy, copy);
        assert!(!state.objects[&id].is_token);
        let check = |state: &GameState, expected: Option<&CoreType>| {
            for (kind, tf) in [
                (CoreType::Creature, TypeFilter::Creature),
                (CoreType::Land, TypeFilter::Land),
            ] {
                let mut def = TriggerDefinition::new(TriggerMode::ChangesZone);
                def.destination = Some(Zone::Graveyard);
                def.valid_card = Some(TargetFilter::Typed(TypedFilter::card().with_type(tf)));
                let wanted = expected == Some(&kind);
                assert_eq!(scalar(event, &def, &ctx, state), wanted);
                def.mode = TriggerMode::ChangesZoneAll;
                def.batched = true;
                assert_eq!(grouped(event, &def, &ctx, state), wanted);
                if !copy {
                    // CR 603.10a: a named battlefield departure still sees the creature.
                    def.origin = Some(Zone::Battlefield);
                    assert_eq!(
                        grouped(event, &def, &ctx, state),
                        kind == CoreType::Creature
                    );
                }
            }
        };
        let expected = (!copy).then_some(&arrived);
        check(&state, expected);
        move_to_zone(&mut state, id, Zone::Battlefield, &mut Vec::new());
        let obj = state.objects.get_mut(&id).unwrap();
        obj.base_card_types.core_types = vec![later];
        obj.card_types.core_types = vec![later];
        move_to_zone(&mut state, id, Zone::Graveyard, &mut Vec::new());
        assert_ne!(ObjectIncarnationRef::from_object(&state.objects[&id]), pin);
        assert_eq!(state.objects[&id].card_types.core_types, [later]);
        assert!(state.zone_changes_this_turn.iter().any(|row| {
            row.from_zone == Some(Zone::Graveyard)
                && row
                    .trigger_source_context()
                    .is_some_and(|ctx| ctx.identity.reference == pin)
        }));
        check(&state, expected);
        if !copy {
            // CR 731.2d: the merged permanent's top component can mask this card.
            for top_token in [false, true] {
                let mut merged = state.clone();
                let object = merged.objects.get_mut(&id).unwrap();
                object.is_token = top_token;
                object.pre_merge_is_token = Some(!top_token);
                assert_eq!(object.is_represented_by_a_card(), !top_token);
                check(&merged, top_token.then_some(&arrived));
            }
        }
        let mut missing = state.clone();
        missing.objects.remove(&id);
        check(&missing, None);
        state.zone_changes_this_turn.clear();
        check(&state, None);
    }
}

#[test]
fn graveyard_card_gate_requires_a_positive_noun_and_intrinsic_card() {
    use engine::types::ability::TypedFilter;

    // No printed card uses these compound filters. Vary only the subject of
    // Titania's life gain, keeping a creature requirement in every case.
    let db = shared_card_db().expect("integration card database");
    let titania = &db
        .get_face_by_name("Titania, Voice of Gaea")
        .unwrap()
        .triggers[0];
    let card = TargetFilter::Typed(TypedFilter::card());
    let creature = TargetFilter::Typed(TypedFilter::creature());
    let or_card = |other| TargetFilter::Or {
        filters: vec![other, card.clone()],
    };
    for (noun, requires_card) in [
        (card.clone(), true),
        (or_card(card.clone()), true),
        (or_card(creature.clone()), false),
        (or_card(TargetFilter::Or { filters: vec![] }), false),
        (
            or_card(TargetFilter::Not {
                filter: Box::new(card.clone()),
            }),
            false,
        ),
    ] {
        for (name, graveyard_type) in [
            ("Grizzly Bears", CoreType::Creature),
            ("Forest", CoreType::Land),
        ] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let watcher = scenario.add_creature(P0, "Watcher", 2, 2).id();
            let subject = scenario.add_real_card(P0, name, Zone::Library, db);
            let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db);
            let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
            let mut runner = scenario.build();
            add_mana(&mut runner, P0, ManaType::White, 2);
            cast_until_resolved(&mut runner, summons, &[]);
            assert_settled(&runner);
            // CR 701.40a: both manifested cards are creatures before Murder.
            assert_eq!(
                runner.state().objects[&subject].card_types.core_types,
                [CoreType::Creature]
            );
            let mut trigger = titania.clone();
            trigger.valid_card = Some(TargetFilter::And {
                filters: vec![creature.clone(), noun.clone()],
            });
            runner
                .state_mut()
                .objects
                .get_mut(&watcher)
                .unwrap()
                .push_printed_trigger(trigger);
            let before = life(&runner, P0);
            add_mana(&mut runner, P0, ManaType::Black, 3);
            cast_until_resolved(&mut runner, murder, &[subject]);
            assert!(runner.state().graveyard_of(P0).contains(&subject));
            assert_eq!(
                runner.state().objects[&subject].card_types.core_types,
                [graveyard_type]
            );
            // CR 603.6c + CR 603.10: a mandatory card noun reads the
            // graveyard face. The departure creature satisfies the other cases.
            let fires = !requires_card || graveyard_type == CoreType::Creature;
            assert_teysa_triggers(
                &mut runner,
                if fires {
                    std::slice::from_ref(&watcher)
                } else {
                    &[]
                },
            );
            drain_to_optional_or_priority(&mut runner);
            assert_settled(&runner);
            assert_eq!(life(&runner, P0), before + if fires { 2 } else { 0 });
        }
    }
}

fn assert_legacy_graveyard_limit_refused(wire: Value) {
    let error = serde_json::from_value::<PersistedGameState>(wire)
        .expect_err("the old limit must fail before rehydration");
    assert_eq!(
        error.to_string(),
        "RESTORE_INCOMPATIBLE_GRAVEYARD_TRIGGER_LIMIT: incompatible graveyard trigger limit: legacy once-per-turn firing ledger"
    );
}

#[test]
fn dellian_capture_refuses_both_legacy_ledgers_independently() {
    use engine::types::game_state::{
        dellian_loop_test_scenario, record_captured_onsets, record_captured_onsets_json,
    };
    let dump = include_bytes!("../fixtures/dellian_emblem_conqueror_4p.json.gz");
    let capture: Value = serde_json::from_reader(flate2::read::GzDecoder::new(&dump[..])).unwrap();
    let original = &capture["gameState"];
    let assert_casts_refused = |board: Value| {
        let error = serde_json::from_value::<PersistedGameState>(board).unwrap_err();
        assert_eq!(error.to_string(), "RESTORE_INCOMPATIBLE_SPELLS_CAST_LAST_TURN: legacy spells_cast_last_turn snapshot cannot say which player cast the spells of the previous turn; restore a save taken after a turn in which no spell was cast");
    };
    assert_casts_refused(original.clone());
    let mut without_total = original.clone();
    without_total
        .as_object_mut()
        .unwrap()
        .remove("spells_cast_last_turn");
    assert_legacy_graveyard_limit_refused(without_total);

    let mut setup = capture.clone();
    record_captured_onsets(&mut setup);
    let via_json: Value =
        serde_json::from_str(&record_captured_onsets_json(&capture.to_string())).unwrap();
    for document in [&setup, &via_json] {
        let board = &document["gameState"];
        assert_eq!(board["objects"], original["objects"]);
        assert_eq!(board["deck_pools"], original["deck_pools"]);
        assert_legacy_graveyard_limit_refused(board.clone());
    }

    let mut board = dellian_loop_test_scenario()["gameState"].take();
    serde_json::from_value::<PersistedGameState>(board.clone())
        .unwrap()
        .into_game_state()
        .unwrap();
    // Reintroduce one recorded definition at a time on the otherwise loadable board.
    for name in ["Sand Scout", "Crawling Sensation"] {
        let (id, object) = original["objects"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, object)| object["name"] == name)
            .unwrap();
        let mut legacy = board.clone();
        let base = legacy["objects"][id]["base_trigger_definitions"]
            .as_array_mut()
            .unwrap();
        assert_eq!(base.len(), 1);
        base.push(object["base_trigger_definitions"][1].clone());
        assert_eq!(
            legacy["objects"][id]["base_trigger_definitions"],
            object["base_trigger_definitions"]
        );
        assert_legacy_graveyard_limit_refused(legacy);
    }
    board["spells_cast_last_turn"] = original["spells_cast_last_turn"].clone();
    assert_casts_refused(board);
}

#[test]
fn legacy_graveyard_limit_without_card_rejects_arrivals_but_accepts_deaths() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    let sefris = scenario.add_real_card(P0, "Sefris of the Hidden Ways", Zone::Battlefield, db);
    let infestation = scenario.add_real_card(P0, "Crawling Infestation", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Morbid Opportunist", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Crawling Sensation", Zone::Battlefield, db);
    let current = capture_graveyard_game(&mut scenario.build());
    assert_settled(&restore_graveyard_game(current.clone()));
    for (id, slot) in [(sefris, 0), (infestation, 1)] {
        let mut legacy = current.clone();
        let def = legacy
            .pointer_mut(&format!(
                "/state/objects/{}/base_trigger_definitions/{slot}",
                id.0
            ))
            .unwrap();
        assert_eq!(def["constraint"]["max"], 1);
        def["constraint"] = serde_json::json!({"type":"OncePerTurn"});
        def["valid_card"]["type_filters"] = serde_json::json!(["Creature"]);
        if id == infestation {
            // v0.100.0 used controller scope and ignored the turn window.
            def["valid_card"]["controller"] = serde_json::json!("You");
            def["valid_card"]["properties"] = serde_json::json!([]);
            def["condition"] = Value::Null;
        } else {
            // v0.119.0 stored Sefris with ownership but no Card qualifier.
            assert_eq!(def["valid_card"]["properties"][0]["type"], "Owned");
        }
        assert_legacy_graveyard_limit_refused(legacy);
    }
}

#[test]
fn legacy_graveyard_limit_is_rejected_on_either_board_and_stored_face() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    let scout = scenario.add_real_card(P0, "Sand Scout", Zone::Battlefield, db);
    let mdfc = scenario.add_real_card(P0, "Kazandu Mammoth", Zone::Hand, db);
    let sensation = scenario.add_real_card(P0, "Crawling Sensation", Zone::Battlefield, db);
    let mut state = scenario.build().state().clone();
    let source = &state.objects[&scout];
    let key = source.trigger_definition_ref(&source.trigger_definitions[1]);
    let origin = engine::types::ability::TriggerPrintedOrigin {
        printed_ref: source.base_printed_ref.clone().unwrap(),
        printed_occurrence: 1,
    };
    let arrival = source.base_trigger_definitions[1].clone();
    let first = &state.objects[&sensation];
    let first_origin = engine::types::ability::TriggerPrintedOrigin {
        printed_ref: first.base_printed_ref.clone().unwrap(),
        printed_occurrence: 1,
    };
    let first_arrival = first.base_trigger_definitions[1].clone();
    // A stored copy in slot zero, with a different display face and donor slot.
    let stored = state
        .objects
        .get_mut(&mdfc)
        .unwrap()
        .back_face
        .as_mut()
        .unwrap();
    stored.trigger_definitions = vec![arrival, first_arrival].into();
    stored.trigger_printed_origins = vec![Some(origin), Some(first_origin)];
    for spent in [false, true] {
        if spent {
            state.trigger_fire_counts_this_turn.insert(key.clone(), 1);
        }
        let board = engine::types::game_state::with_recovered_payment_board(state.clone());
        let trusted = serde_json::to_value(PersistedGameState::capture(board)).unwrap();
        for (current, root) in [(trusted["state"].clone(), ""), (trusted, "/state")] {
            let restored = restore_graveyard_game(current.clone());
            assert_eq!(
                restored
                    .state()
                    .trigger_fire_counts_this_turn
                    .get(&key)
                    .copied(),
                spent.then_some(1)
            );
            for path in ["", "/payment_transaction/recovered/state"] {
                for slot in [
                    format!("objects/{}/base_trigger_definitions/1", sensation.0),
                    format!("objects/{}/back_face/trigger_definitions/1", mdfc.0),
                ] {
                    let mut legacy = current.clone();
                    let trigger = legacy.pointer_mut(&format!("{root}{path}/{slot}")).unwrap();
                    assert_eq!(trigger["zone_change_occurrence"], "FirstEachTurn");
                    assert!(trigger["constraint"].is_null());
                    trigger
                        .as_object_mut()
                        .unwrap()
                        .remove("zone_change_occurrence");
                    trigger.as_object_mut().unwrap().remove("description");
                    trigger["constraint"] = if spent {
                        serde_json::json!({"type":"OncePerTurn","spent_by":"Triggering"})
                    } else {
                        serde_json::json!({"type":"OncePerTurn"})
                    };
                    assert_legacy_graveyard_limit_refused(legacy);
                }
                for slot in [
                    format!("objects/{}/base_trigger_definitions/1", scout.0),
                    format!("objects/{}/back_face/trigger_definitions/0", mdfc.0),
                ] {
                    let mut legacy = current.clone();
                    let limit = legacy
                        .pointer_mut(&format!("{root}{path}/{slot}/constraint"))
                        .unwrap();
                    assert_eq!(
                        *limit,
                        serde_json::json!({"type":"MaxTimesPerTurn","max":1})
                    );
                    *limit = if spent {
                        serde_json::json!({"type":"OncePerTurn","spent_by":"Triggering"})
                    } else {
                        serde_json::json!({"type":"OncePerTurn"})
                    };
                    if spent {
                        let board = legacy.pointer_mut(&format!("{root}{path}")).unwrap();
                        board["trigger_fire_counts_this_turn"] = serde_json::json!([]);
                        board["triggers_fired_this_turn"] = serde_json::json!([key]);
                    }
                    assert_legacy_graveyard_limit_refused(legacy);
                }
            }
        }
    }
}

#[test]
fn legacy_graveyard_limit_is_scoped_to_the_same_definition_including_nested_grants() {
    use engine::types::ability::{TriggerConstraint, TriggerLimitSpend};
    let db = shared_card_db().expect("integration card database");
    let mut scout = db.get_face_by_name("Sand Scout").unwrap().triggers[1].clone();
    let mut first = db.get_face_by_name("Crawling Sensation").unwrap().triggers[1].clone();
    let mut state = GameState::new_two_player(42);
    let id = engine::game::zones::create_object(
        &mut state,
        engine::types::identifiers::CardId(1),
        PlayerId(0),
        "Unprinted".into(),
        Zone::Hand,
    );
    let object = state.objects.get_mut(&id).unwrap();
    object.push_printed_trigger(first.clone());
    // A grant's quoted restriction and a sibling's description cannot
    // supply an explicit restriction for this first-event definition.
    first
        .description
        .as_mut()
        .unwrap()
        .push_str(r#" It gains "This ability triggers only once each turn.""#);
    object.push_printed_trigger(first.clone());
    first.description = None;
    object.push_printed_trigger(first.clone());
    let mut indicated = scout.clone();
    indicated.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::IndicatedAction,
    });
    object.push_printed_trigger(indicated);
    let mut elsewhere = scout.clone();
    elsewhere.destination = Some(Zone::Exile);
    elsewhere.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::Triggering,
    });
    object.push_printed_trigger(elsewhere);
    let mut parent = scout.clone();
    *parent.execute.as_mut().unwrap().effect = Effect::CreateEmblem {
        kind: Default::default(),
        statics: vec![],
        triggers: vec![scout.clone(), first],
    };
    object.push_printed_trigger(parent);
    let mut genuine = scout.clone();
    genuine.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::Triggering,
    });
    genuine.event_occurrence = Some(EventOccurrence::Any);
    object.push_printed_trigger(genuine);
    // Unknown heads do not borrow a sibling's restriction or the description's event.
    let mut unknown = scout.clone();
    unknown.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::Triggering,
    });
    unknown.mode = TriggerMode::Unknown("whenever one or more creatures die".into());
    object.push_printed_trigger(unknown.clone());
    unknown.mode = TriggerMode::Unknown(
        "whenever one or more land cards are put into your graveyard from anywhere".into(),
    );
    unknown.description = Some(
        r#"Whenever one or more land cards are put into your graveyard from anywhere, target creature gains "This ability triggers only once each turn.""#.into(),
    );
    object.push_printed_trigger(unknown);
    let current = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
    serde_json::from_value::<PersistedGameState>(current.clone())
        .expect("unrelated and first-event limits remain valid");
    // Keep the parent and sibling current. The nested grant alone lacks
    // the occurrence selector, including on a sparse clause-only wire.
    let nested = format!(
        "/state/objects/{}/base_trigger_definitions/5/execute/effect/triggers/1",
        id.0
    );
    for clause in [
        None,
        Some(OriginConstraint::Equals(Zone::Graveyard)),
        Some(OriginConstraint::OneOf(vec![Zone::Graveyard])),
    ] {
        let mut legacy = current.clone();
        let trigger = legacy.pointer_mut(&nested).unwrap();
        assert_eq!(trigger["zone_change_occurrence"], "FirstEachTurn");
        trigger["zone_change_occurrence"] = Value::Null;
        trigger["constraint"] = serde_json::json!({"type":"OncePerTurn"});
        if let Some(constraint) = clause {
            let group = ZoneChangeClause {
                origin: OriginConstraint::Any,
                destination: None,
                destination_constraint: constraint,
                valid_card: None,
            };
            trigger["zone_change_clauses"] = serde_json::json!([group]);
            trigger["origin"] = serde_json::json!("Battlefield");
            trigger["destination"] = serde_json::json!("Exile");
            trigger.as_object_mut().unwrap().remove("valid_card");
            trigger.as_object_mut().unwrap().remove("description");
        }
        assert_legacy_graveyard_limit_refused(legacy);
    }
    scout.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::Triggering,
    });
    for slot in ["5", "5/execute/effect/triggers/0"] {
        let mut legacy = current.clone();
        let definition = legacy
            .pointer_mut(&format!(
                "/state/objects/{}/base_trigger_definitions/{slot}",
                id.0
            ))
            .unwrap();
        assert_eq!(definition["constraint"]["max"], 1);
        *definition = serde_json::to_value(&scout).unwrap();
        assert_legacy_graveyard_limit_refused(legacy);
    }
}

fn assert_sand_warriors(runner: &GameRunner, expected: usize) {
    assert_settled(runner);
    let tokens = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|o| o.is_token && o.card_types.subtypes == ["Sand", "Warrior"])
        .collect::<Vec<_>>();
    assert_eq!(tokens.len(), expected);
    assert!(tokens.iter().all(|token| token.controller == P0));
}

// No printed source pairs these two abilities. Sand Scout and Titania both
// see the same land card, but only Scout prints a firing ceiling.
#[test]
fn doubler_reads_only_the_selected_graveyard_firing_ceiling() {
    use engine::types::ability::{TriggerConstraint, TriggerLimitSpend};

    let db = shared_card_db().expect("integration card database");
    let scout = db.get_face_by_name("Sand Scout").unwrap().triggers[1].clone();
    let titania = db
        .get_face_by_name("Titania, Voice of Gaea")
        .unwrap()
        .triggers[0]
        .clone();
    assert_eq!(scout.valid_card, titania.valid_card);
    assert_eq!(titania.constraint, None);
    let mut twice = titania.clone();
    twice.constraint = Some(TriggerConstraint::MaxTimesPerTurn { max: 2 });
    let mut action = titania.clone();
    action.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::IndicatedAction,
    });
    let mut once = titania.clone();
    once.constraint = Some(TriggerConstraint::OncePerTurn {
        spent_by: TriggerLimitSpend::Triggering,
    });
    once.event_occurrence = Some(EventOccurrence::Any);
    // No printed source combines Sensation's first event and Scout's ceiling.
    let mut combined = titania.clone();
    combined.event_occurrence = Some(EventOccurrence::FirstEachTurn);
    combined.constraint = scout.constraint.clone();
    for (sibling, prior, firings) in [
        (&titania, false, 2),
        (&twice, false, 2),
        (&action, false, 2),
        (&once, false, 1),
        (&once, true, 1),
        (&combined, false, 1),
        (&combined, true, 0),
    ] {
        for reverse in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let watcher = scenario.add_creature(P0, "Watcher", 2, 2).id();
            scenario.add_real_card(P0, "Teysa Karlov", Zone::Battlefield, db);
            let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
            let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db);
            let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
            let earlier = prior.then(|| {
                (
                    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db),
                    scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db),
                    scenario.add_real_card(P0, "Crawling Sensation", Zone::Hand, db),
                )
            });
            let mut runner = scenario.build();
            if let Some((land, rain, sensation)) = earlier {
                add_mana(&mut runner, P0, ManaType::Red, 3);
                cast_until_resolved(&mut runner, rain, &[land]);
                assert_settled(&runner);
                assert!(runner.state().graveyard_of(P0).contains(&land));
                add_mana(&mut runner, P0, ManaType::Green, 3);
                cast_until_resolved(&mut runner, sensation, &[]);
                assert_settled(&runner);
                assert!(runner.state().battlefield.contains(&sensation));
            }
            let source = runner.state_mut().objects.get_mut(&watcher).unwrap();
            let mut siblings = [scout.clone(), sibling.clone()];
            if reverse {
                siblings.reverse();
            }
            for def in siblings {
                source.push_printed_trigger(def);
            }
            // CR 113.2c: the two printed slots have independent limits.
            let scout_key =
                source.trigger_definition_ref(&source.trigger_definitions[usize::from(reverse)]);
            let sibling_key =
                source.trigger_definition_ref(&source.trigger_definitions[usize::from(!reverse)]);
            add_mana(&mut runner, P0, ManaType::White, 2);
            cast_until_resolved(&mut runner, summons, &[]);
            assert_settled(&runner);
            assert_eq!(
                runner.state().objects[&forest].card_types.core_types,
                [CoreType::Creature]
            );
            let before = life(&runner, P0);
            add_mana(&mut runner, P0, ManaType::Black, 3);
            cast_until_resolved(&mut runner, murder, &[forest]);
            assert!(runner.state().graveyard_of(P0).contains(&forest));
            assert_eq!(
                runner.state().objects[&forest].card_types.core_types,
                [CoreType::Land]
            );
            // CR 101.2 + CR 603.2d: for this lone death, Teysa adds a
            // firing unless the selected ability has reached its printed ceiling.
            assert_teysa_triggers(&mut runner, &[watcher; 3][..=firings]);
            let state = runner.state();
            assert_eq!(
                state.trigger_fire_counts_this_turn.get(&scout_key),
                Some(&1)
            );
            if sibling == &once {
                assert_eq!(
                    state.triggers_fired_this_turn,
                    std::collections::HashSet::from([sibling_key])
                );
            } else if sibling == &combined {
                assert_eq!(
                    state
                        .trigger_fire_counts_this_turn
                        .get(&sibling_key)
                        .copied(),
                    (firings == 1).then_some(1)
                );
            }
            drain_to_optional_or_priority(&mut runner);
            assert_sand_warriors(&runner, 1);
            assert_eq!(
                life(&runner, P0),
                before + 2 * i32::try_from(firings).unwrap()
            );
        }
    }
}

#[test]
fn copied_crawling_infestation_rejects_the_legacy_unknown_trigger() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let infestation = scenario.add_real_card(P0, "Crawling Infestation", Zone::Battlefield, db);
    let copy = scenario.add_real_card(P0, "Copy Enchantment", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_mana(&mut runner, P0, ManaType::Blue, 3);
    runner.cast(copy).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("expected Copy Enchantment's entry replacement");
    };
    let index = candidates
        .iter()
        .position(|choice| choice.source_id == copy && choice.description != "Decline")
        .unwrap();
    runner.act(GameAction::ChooseReplacement { index }).unwrap();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::CopyTargetChoice { player: P0, source_id, valid_targets, .. }
            if *source_id == copy && valid_targets.contains(&infestation)
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(infestation)),
        })
        .unwrap();

    // CR 707.2: a current copy keeps the printed trigger through checked restore.
    let mut save = capture_graveyard_game(&mut runner);
    let restored = restore_graveyard_game(save.clone());
    assert_settled(&restored);
    let printed = &db
        .get_face_by_name("Crawling Infestation")
        .unwrap()
        .triggers[1];
    assert_eq!(
        &restored.state().objects[&copy].trigger_definitions[1].definition,
        printed
    );

    // The pre-fix export had an Unknown head and no zone, filters or turn condition.
    // Reproduce that entry on the copy alone, leaving its donor current.
    let slot = format!("/state/objects/{}/trigger_definitions/1/definition", copy.0);
    let definition = save.pointer_mut(&slot).unwrap();
    assert_eq!(*definition, serde_json::to_value(printed).unwrap());
    definition["mode"] = serde_json::json!({
        "Unknown": "whenever one or more creature cards are put into your graveyard from anywhere during your turn"
    });
    definition["constraint"] = serde_json::json!({"type": "OncePerTurn"});
    definition["batched"] = serde_json::json!(false);
    for field in ["valid_card", "destination", "valid_target", "condition"] {
        definition[field] = serde_json::Value::Null;
    }
    assert_legacy_graveyard_limit_refused(save);
}

#[test]
fn copied_sensation_rejects_a_legacy_land_filter_after_the_first_arrival() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db);
    let sensation = scenario.add_real_card(P0, "Crawling Sensation", Zone::Battlefield, db);
    let copy = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db);
    let [(first, rain), (second, next_rain)] = std::array::from_fn(|_| {
        (
            scenario.add_real_card(P0, "Forest", Zone::Battlefield, db),
            scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db),
        )
    });
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_mana(&mut runner, P0, ManaType::Red, 3);
    cast_until_resolved(&mut runner, rain, &[first]);
    assert!(runner.state().graveyard_of(P0).contains(&first));
    resolve_infestation_trigger(&mut runner, sensation);
    assert_insects(&runner, 1);

    add_mana(&mut runner, P0, ManaType::Blue, 3);
    cast_until_resolved(&mut runner, copy, &[sensation]);
    let token = runner.state().last_created_token_ids[0];
    let current = capture_graveyard_game(&mut runner);
    let mut restored = restore_graveyard_game(current.clone());
    // CR 707.2: the copy carries the printed trigger through restore.
    let printed = &db.get_face_by_name("Crawling Sensation").unwrap().triggers[1];
    let recipient = &restored.state().objects[&token];
    assert!(recipient.is_token && restored.state().battlefield.contains(&token));
    assert_eq!(recipient.controller, P0);
    assert_eq!(&recipient.base_trigger_definitions[1], printed);
    assert_eq!(&recipient.trigger_definitions[1].definition, printed);
    // CR 603.2 + CR 603.2c: only the first land arrival this turn matches,
    // even for the token that entered after it.
    add_mana(&mut restored, P0, ManaType::Red, 3);
    cast_until_resolved(&mut restored, next_rain, &[second]);
    assert!(restored.state().graveyard_of(P0).contains(&second));
    assert_settled(&restored);
    let insects = restored
        .state()
        .battlefield
        .iter()
        .map(|id| &restored.state().objects[id])
        .filter(|o| o.is_token && o.card_types.subtypes == ["Insect"])
        .count();
    assert_eq!(insects, 1);

    assert_eq!(
        printed.event_occurrence,
        Some(EventOccurrence::FirstEachTurn)
    );
    assert_eq!(printed.constraint, None);
    let printed = serde_json::to_value(printed).unwrap();
    assert_eq!(
        printed["valid_card"]["type_filters"],
        serde_json::json!(["Land", "Card"])
    );
    assert_eq!(
        printed["valid_card"]["properties"],
        serde_json::json!([{"type":"Owned","controller":"You"}])
    );
    for slot in [
        "base_trigger_definitions/1",
        "trigger_definitions/1/definition",
    ] {
        for card_noun in [true, false] {
            let mut legacy = current.clone();
            let trigger = legacy
                .pointer_mut(&format!("/state/objects/{}/{slot}", token.0))
                .unwrap();
            assert_eq!(*trigger, printed);
            trigger
                .as_object_mut()
                .unwrap()
                .remove("zone_change_occurrence");
            trigger["constraint"] = serde_json::json!({"type":"OncePerTurn"});
            if !card_noun {
                // v0.119.0 stored Land and ownership but omitted Card.
                trigger["valid_card"]["type_filters"] = serde_json::json!(["Land"]);
            }
            assert_eq!(
                legacy
                    .pointer(&format!("/state/objects/{}/{slot}", sensation.0))
                    .unwrap(),
                &printed
            );
            assert_legacy_graveyard_limit_refused(legacy);
        }
    }
}

#[test]
fn copied_sand_scout_limit_rejects_old_token_transient_and_departure_slots() {
    use engine::types::ability::{ContinuousModification, TriggerConstraint, TriggerPrintedOrigin};
    let db = shared_card_db().expect("integration card database");
    for (spell, depart) in [
        ("Cackling Counterpart", false),
        ("Mirrorweave", false),
        ("Cackling Counterpart", true),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let scout = scenario.add_real_card(P0, "Sand Scout", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let copy = scenario.add_real_card(P0, spell, Zone::Hand, db);
        let pacifism = scenario.add_real_card(P0, "Pacifism", Zone::Hand, db);
        let lands = std::array::from_fn::<_, 2, _>(|_| {
            (
                scenario.add_real_card(P0, "Forest", Zone::Battlefield, db),
                scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db),
            )
        });
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        add_mana(&mut runner, P0, ManaType::Blue, 4);
        cast_until_resolved(&mut runner, copy, &[scout]);
        assert_settled(&runner);
        // CR 707.2: both kinds of copy carry the printed trigger.
        let recipient = if spell == "Mirrorweave" {
            bears
        } else {
            let id = runner.state().last_created_token_ids[0];
            assert!(runner.state().objects[&id].is_token);
            id
        };
        let printed = db.get_face_by_name("Sand Scout").unwrap().triggers[1].clone();
        assert_eq!(
            printed.constraint,
            Some(TriggerConstraint::MaxTimesPerTurn { max: 1 })
        );
        assert_eq!(
            runner.state().objects[&recipient].trigger_definitions[1].definition,
            printed
        );
        let (carrier, origins_key, definitions_key) = if depart {
            add_mana(&mut runner, P0, ManaType::White, 2);
            cast_until_resolved(&mut runner, pacifism, &[recipient]);
            assert_settled(&runner);
            assert_eq!(
                runner.state().objects[&pacifism].attached_to,
                Some(recipient.into())
            );
            add_mana(&mut runner, P0, ManaType::Black, 3);
            cast_until_resolved(&mut runner, murder, &[recipient]);
            let index = runner
                .state()
                .zone_changes_this_turn
                .iter()
                .position(|r| {
                    r.object_id == recipient
                        && r.from_zone == Some(Zone::Battlefield)
                        && r.to_zone == Zone::Graveyard
                })
                .expect("the attached Scout token died");
            (
                format!("/state/zone_changes_this_turn/{index}/departure_copy/source/values"),
                "trigger_printed_origins",
                "trigger_definitions",
            )
        } else if recipient == bears {
            let (index, slot) = runner
                .state()
                .transient_continuous_effects
                .iter()
                .enumerate()
                .find_map(|(index, effect)| {
                    let slot = effect.modifications.iter().position(|m| {
                        matches!(
                            m, ContinuousModification::CopyValues { values, .. }
                                if values.trigger_definitions.get(1) == Some(&printed)
                        )
                    })?;
                    Some((index, slot))
                })
                .expect("Mirrorweave granted the trigger to the Bears");
            (
                format!("/state/transient_continuous_effects/{index}/modifications/{slot}/values"),
                "trigger_printed_origins",
                "trigger_definitions",
            )
        } else {
            (
                format!("/state/objects/{}", recipient.0),
                "base_trigger_printed_origins",
                "base_trigger_definitions",
            )
        };
        let current = capture_graveyard_game(&mut runner);
        let donor = format!("/state/objects/{}/base_trigger_definitions/1", scout.0);
        let slot = format!("{carrier}/{definitions_key}/1");
        let origin: TriggerPrintedOrigin = serde_json::from_value(
            current
                .pointer(&format!("{carrier}/{origins_key}/1"))
                .unwrap()
                .clone(),
        )
        .unwrap();
        assert_eq!(
            db.get_face_by_printed_ref(&origin.printed_ref)
                .unwrap()
                .triggers[origin.printed_occurrence],
            printed
        );
        let mut restored = restore_graveyard_game(current.clone());
        assert_settled(&restored);
        if !depart {
            assert_eq!(
                restored.state().objects[&recipient].trigger_definitions[1].definition,
                printed
            );
            // CR 707.2 + CR 603.2c: the copy and original each have their own limit.
            for ((land, rain), sources) in lands.into_iter().zip([vec![scout, recipient], vec![]]) {
                add_mana(&mut restored, P0, ManaType::Red, 3);
                cast_until_resolved(&mut restored, rain, &[land]);
                assert!(restored.state().graveyard_of(P0).contains(&land));
                assert_teysa_triggers(&mut restored, &sources);
                drain_to_optional_or_priority(&mut restored);
                assert_sand_warriors(&restored, 2);
            }
        }
        let mut slots = vec![slot];
        if !depart {
            slots.push(format!(
                "/state/objects/{}/trigger_definitions/1/definition",
                recipient.0
            ));
        }
        for without_card in [false, true] {
            for path in &slots {
                let mut legacy = current.clone();
                let definition = legacy.pointer_mut(path).unwrap();
                assert_eq!(*definition, serde_json::to_value(&printed).unwrap());
                definition["constraint"] = serde_json::json!({"type":"OncePerTurn"});
                if without_card {
                    definition["valid_card"]["type_filters"] = serde_json::json!(["Land"]);
                } else {
                    // Without text the old Scout and Sensation limits have
                    // the same wire shape, including on temporary copies.
                    definition.as_object_mut().unwrap().remove("description");
                }
                assert_eq!(
                    legacy.pointer(&donor).unwrap(),
                    &serde_json::to_value(&printed).unwrap()
                );
                assert_legacy_graveyard_limit_refused(legacy);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SmallpoxDiscard {
    Automatic,
    Chosen,
    LibraryOfLeng(bool),
    BothPlayers(PlayerId),
    Grouped,
}

fn disa_smallpox(discard: SmallpoxDiscard, named: &str) {
    use SmallpoxDiscard::*;
    let caster = if let BothPlayers(player) = discard {
        player
    } else {
        P0
    };
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let watcher = if matches!(discard, Grouped) {
        scenario.add_real_card(P0, "Voracious Brood", Zone::Battlefield, db)
    } else {
        scenario.add_real_card(P0, "Disa the Restless", Zone::Battlefield, db)
    };
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db);
    let conspiracy = scenario.add_real_card(P0, "Conspiracy", Zone::Hand, db);
    let swift = scenario.add_real_card(P0, "Swift Reconfiguration", Zone::Hand, db);
    let pox = scenario.add_real_card(caster, "Smallpox", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let leng = if let LibraryOfLeng(accept) = discard {
        Some((
            scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db),
            accept,
        ))
    } else {
        None
    };
    let opponent = if matches!(discard, BothPlayers(_)) {
        let other = scenario.add_real_card(P1, "Grizzly Bears", Zone::Hand, db);
        if caster == P1 {
            scenario.add_real_card(P1, "Island", Zone::Library, db);
        } else {
            scenario.add_real_card(P1, "Island", Zone::Hand, db);
        }
        Some(other)
    } else {
        None
    };
    if !matches!(discard, Automatic) {
        scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    }
    let mut runner = scenario.build();
    if matches!(discard, Grouped) {
        // No printed grouped Lhurgoyf counter trigger. Keep Brood's
        // quantity and use Disa's single exclusion clause as its subject.
        let mut def = db.get_face_by_name("Voracious Brood").unwrap().triggers[0].clone();
        assert_typed_subject(
            &def.valid_card,
            &[TypeFilter::Creature, TypeFilter::Card],
            Some(ControllerRef::You),
        );
        assert!(matches!(
            def.execute.as_ref().unwrap().effect.as_ref(),
            Effect::PutCounter {
                count: QuantityExpr::Ref {
                    qty: engine::types::ability::QuantityRef::EventContextAmount
                },
                ..
            }
        ));
        let disa = &db.get_face_by_name("Disa the Restless").unwrap().triggers[0];
        assert_exclusion_subject(disa, TriggerMode::ChangesZone);
        def.zone_change_clauses
            .clone_from(&disa.zone_change_clauses);
        // Disa stores the subject on the clause alone. A scalar recount
        // would miss the accepted subject and leave the count unset.
        def.valid_card.clone_from(&disa.valid_card);
        runner
            .state_mut()
            .objects
            .get_mut(&watcher)
            .unwrap()
            .install_trigger_base_definitions(vec![def].into())
            .unwrap();
    }
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    add_mana(&mut runner, P0, ManaType::Black, 5);
    runner.cast(conspiracy).choose_option(named).resolve();
    assert_settled(&runner);
    add_mana(&mut runner, P0, ManaType::White, 1);
    cast_until_resolved(&mut runner, swift, &[watcher]);
    assert_settled(&runner);
    let state = runner.state();
    assert_eq!(state.objects[&swift].attached_to, Some(watcher.into()));
    assert!(state.objects[&watcher]
        .card_types
        .subtypes
        .iter()
        .any(|t| t == "Vehicle"));
    assert_eq!(
        state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects[id]
                .card_types
                .core_types
                .contains(&CoreType::Creature))
            .collect::<Vec<_>>(),
        [conspiracy]
    );
    assert_eq!(state.objects[&bears].zone, Zone::Hand);
    assert_eq!(state.objects[&bears].card_types.subtypes, [named]);
    if caster == P1 {
        runner.advance_to_upkeep();
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, P1);
        assert_settled(&runner);
    }
    add_mana(&mut runner, caster, ManaType::Black, 2);
    cast_until_resolved(&mut runner, pox, &[]);
    let choose = |runner: &mut GameRunner, who, card| {
        let WaitingFor::DiscardChoice {
            player,
            cards,
            count,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Smallpox discard, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, who);
        assert_eq!(*count, 1);
        assert_eq!(cards.len(), 2);
        assert!(cards.contains(&card));
        runner
            .act(GameAction::SelectCards { cards: vec![card] })
            .unwrap();
    };
    if let Some(other) = opponent {
        // CR 101.4: each player actually chooses, in active-player order.
        if caster == P0 {
            choose(&mut runner, P0, bears);
            choose(&mut runner, P1, other);
        } else {
            choose(&mut runner, P1, other);
            choose(&mut runner, P0, bears);
        }
        assert!(runner.state().graveyard_of(P1).contains(&other));
    } else if !matches!(discard, Automatic) {
        choose(&mut runner, P0, bears);
    }
    if let Some((leng, accept)) = leng {
        answer_library_of_leng(&mut runner, leng, accept);
        if accept {
            assert_eq!(runner.state().objects[&bears].zone, Zone::Library);
            assert!(runner.state().graveyard_of(P0).contains(&conspiracy));
            assert_settled(&runner);
            return;
        }
    }
    let state = runner.state();
    assert!(state
        .zone_changes_this_turn
        .iter()
        .any(|row| row.object_id == bears
            && row.from_zone == Some(Zone::Hand)
            && row.to_zone == Zone::Graveyard));
    assert!(state.graveyard_of(P0).contains(&conspiracy));
    assert!(state.graveyard_of(P0).contains(&bears));
    assert_eq!(state.objects[&bears].card_types.subtypes, ["Bear"]);
    // CR 603.10: Conspiracy still applied immediately after the discard.
    if named == "Lhurgoyf" {
        assert_teysa_triggers(&mut runner, &[watcher]);
        let StackEntryKind::TriggeredAbility {
            ability,
            trigger_event: Some(event),
            subject_match_count,
            ..
        } = &runner.state().stack[0].kind
        else {
            panic!("missing accepted discard event");
        };
        assert!(
            matches!(event, engine::types::events::GameEvent::ZoneChanged {object_id, from: Some(Zone::Hand), to: Zone::Graveyard, ..} if *object_id == bears)
        );
        if matches!(discard, Grouped) {
            assert_eq!(*subject_match_count, Some(1));
            let definition = ability.triggered_definition().unwrap();
            let matches = engine::game::triggers::trigger_matcher(definition.mode.clone()).unwrap();
            assert!(!matches(
                event,
                definition,
                ability.trigger_source.as_ref().unwrap(),
                runner.state()
            ));
        }
        drain_to_optional_or_priority(&mut runner);
        if !matches!(discard, Grouped) {
            assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
            assert_eq!(runner.state().objects[&bears].controller, P0);
        }
    }
    assert_settled(&runner);
    if matches!(discard, Grouped) {
        assert_eq!(
            runner.state().objects[&watcher]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            u32::from(named == "Lhurgoyf")
        );
    }
}

#[test]
fn disa_smallpox_prompted_discard() {
    disa_smallpox(SmallpoxDiscard::Chosen, "Elf");
    disa_smallpox(SmallpoxDiscard::Chosen, "Lhurgoyf");
}

#[test]
fn disa_smallpox_automatic_discard() {
    disa_smallpox(SmallpoxDiscard::Automatic, "Lhurgoyf");
}

#[test]
fn disa_smallpox_both_players_choose_in_turn_order() {
    for active in [P0, P1] {
        disa_smallpox(SmallpoxDiscard::BothPlayers(active), "Lhurgoyf");
    }
}

#[test]
fn grouped_smallpox_counts_only_admitted_cards_after_the_grant_ends() {
    disa_smallpox(SmallpoxDiscard::Grouped, "Elf");
    disa_smallpox(SmallpoxDiscard::Grouped, "Lhurgoyf");
}

fn assert_graveyard_history_required(state: &GameState, first: ObjectId, recovered: bool) {
    use engine::types::game_state::with_recovered_payment_board;
    let rows = state
        .zone_changes_this_turn
        .iter()
        .filter(|row| row.object_id == first)
        .filter(|row| {
            matches!(
                (row.from_zone, row.to_zone),
                (Some(Zone::Battlefield), Zone::Graveyard) | (Some(Zone::Graveyard), Zone::Hand)
            )
        })
        .map(|row| row.turn_zone_change_index)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), if recovered { 2 } else { 1 });

    let board = with_recovered_payment_board(state.clone());
    let saved = serde_json::to_value(PersistedGameState::capture(board)).unwrap();
    for (current, root) in [(saved["state"].clone(), ""), (saved, "/state")] {
        assert_settled(&restore_graveyard_game(current.clone()));
        for (path, prefix) in [
            ("", ""),
            (
                "/payment_transaction/recovered/state",
                "recovery checkpoint: ",
            ),
        ] {
            let refuse = |save: Value| {
                let error = serde_json::from_value::<PersistedGameState>(save).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    format!("{prefix}RESTORE_INCOMPATIBLE_GRAVEYARD_HISTORY: incompatible graveyard history: missing zone-change identity")
                );
            };
            for index in &rows {
                let pointer = format!("{root}{path}/zone_changes_this_turn/{index}");
                let mut missing = current.clone();
                assert!(missing
                    .pointer_mut(&pointer)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("trigger_source_context")
                    .unwrap()
                    .is_object());
                refuse(missing);

                let mut bare = current.clone();
                let reference = bare
                    .pointer_mut(&format!(
                        "{pointer}/trigger_source_context/identity/reference"
                    ))
                    .unwrap();
                assert_eq!(reference["object_id"], first.0);
                assert!(reference["incarnation"].is_number());
                *reference = Value::from(first.0);
                refuse(bare);
            }
            let mut old_object = current.clone();
            assert!(old_object
                .pointer_mut(&format!("{root}{path}/objects/{}", first.0))
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove("incarnation")
                .unwrap()
                .is_number());
            refuse(old_object);
        }
    }
}

#[test]
fn sensation_first_land_event_includes_simultaneous_suppressed_departures() {
    use engine::types::events::GameEvent;

    let db = shared_card_db().expect("integration card database");
    for names in [["Forest", "Dryad Arbor"], ["Dryad Arbor", "Forest"]] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let sensation = scenario.add_real_card(P0, "Crawling Sensation", Zone::Battlefield, db);
        let hushbringer = scenario.add_real_card(P0, "Hushbringer", Zone::Battlefield, db);
        let [first, second] =
            names.map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db));
        let forest = if names[0] == "Forest" { first } else { second };
        let spell = scenario.add_real_card(P0, "Armageddon", Zone::Hand, db);
        let mut runner = scenario.build();
        add_mana(&mut runner, P0, ManaType::White, 4);
        runner.cast(spell).commit();
        runner.act(GameAction::PassPriority).unwrap();
        let result = runner.act(GameAction::PassPriority).unwrap();

        // CR 701.8a + CR 700.1: both lands were destroyed in the same event.
        let departures: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ZoneChanged {
                    from: Some(Zone::Battlefield),
                    to: Zone::Graveyard,
                    record,
                    ..
                } => Some((record.object_id, record.co_departed.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(departures, [(first, vec![second]), (second, vec![first])]);
        assert!(runner.state().battlefield.contains(&hushbringer));
        for land in [first, second] {
            assert!(runner.state().graveyard_of(P0).contains(&land));
        }

        // CR 603.2c + CR 700.4: Dryad Arbor's death cannot cause a trigger.
        // The Forest still belongs to the first land event of the turn.
        assert_eq!(trigger_instances(runner.state()), 1, "{names:?}");
        let StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::ZoneChanged { object_id, .. }),
            subject_match_count: Some(1),
            ..
        } = &runner.state().stack[0].kind
        else {
            panic!("expected exactly one admitted land for {names:?}");
        };
        assert_eq!(*object_id, forest);
        resolve_infestation_trigger(&mut runner, sensation);
        assert_insects(&runner, 1);
    }
}

#[test]
fn sensation_counts_lands_before_it_entered_this_turn() {
    let db = shared_card_db().expect("integration card database");
    for (destroy, owner, recover, wipe) in [
        (false, P0, false, false),
        (true, P0, false, false),
        (true, P1, false, false),
        (false, P0, false, true),
        (true, P0, true, true),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let first = scenario.add_real_card(owner, "Forest", Zone::Battlefield, db);
        let rain = scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db);
        let sensation = scenario.add_real_card(P0, "Crawling Sensation", Zone::Hand, db);
        let second = scenario.add_real_card(P0, "Forest", Zone::Library, db);
        let summons = scenario.add_real_card(P0, "Soul Summons", Zone::Hand, db);
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
        let regrowth = recover.then(|| scenario.add_real_card(P0, "Regrowth", Zone::Hand, db));
        let fumigate = wipe.then(|| {
            (
                scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db),
                scenario.add_real_card(P0, "Fumigate", Zone::Hand, db),
            )
        });
        let mut runner = scenario.build();
        if destroy {
            add_mana(&mut runner, P0, ManaType::Red, 3);
            cast_until_resolved(&mut runner, rain, &[first]);
            assert_settled(&runner);
            assert!(runner.state().graveyard_of(owner).contains(&first));
        }
        if let Some(spell) = regrowth {
            add_mana(&mut runner, P0, ManaType::Green, 2);
            cast_until_resolved(&mut runner, spell, &[first]);
            assert_settled(&runner);
            assert_eq!(runner.state().objects[&first].zone, Zone::Hand);
        }
        if let Some((bears, spell)) = fumigate {
            let prior_rows = runner.state().zone_changes_this_turn.len();
            add_mana(&mut runner, P0, ManaType::White, 5);
            cast_until_resolved(&mut runner, spell, &[]);
            assert_settled(&runner);
            assert!(runner.state().graveyard_of(P0).contains(&bears));
            assert!(runner
                .state()
                .instruction_boundary_marks
                .iter()
                .any(|&mark| mark > prior_rows));
        }
        if wipe || (destroy && owner == P0) {
            let save = capture_graveyard_game(&mut runner);
            if destroy {
                assert_graveyard_history_required(runner.state(), first, recover);
            }
            runner = restore_graveyard_game(save);
            if destroy {
                let expected = if recover { Zone::Hand } else { Zone::Graveyard };
                assert_eq!(runner.state().objects[&first].zone, expected);
            }
        }
        add_mana(&mut runner, P0, ManaType::Green, 3);
        cast_until_resolved(&mut runner, sensation, &[]);
        assert_settled(&runner);
        assert!(runner.state().battlefield.contains(&sensation));
        add_mana(&mut runner, P0, ManaType::White, 2);
        cast_until_resolved(&mut runner, summons, &[]);
        assert_settled(&runner);
        // CR 701.40a: the second Forest is a creature while manifested.
        assert_eq!(
            runner.state().objects[&second].card_types.core_types,
            [CoreType::Creature]
        );
        add_mana(&mut runner, P0, ManaType::Black, 3);
        cast_until_resolved(&mut runner, murder, &[second]);
        assert!(runner.state().graveyard_of(P0).contains(&second));
        assert_eq!(
            runner.state().objects[&second].card_types.core_types,
            [CoreType::Land]
        );
        // CR 603.2c: only the first matching event this turn qualifies.
        let expected = if destroy && owner == P0 {
            vec![]
        } else {
            vec![sensation]
        };
        assert_teysa_triggers(&mut runner, &expected);
        drain_to_optional_or_priority(&mut runner);
        assert_insects(&runner, expected.len());
    }
}

// SHAPE — isolate the event qualifier from Sensation's other matcher
// and effect reads to check pre-cast stability and the public parse report.
#[test]
fn first_zone_change_reaches_parse_details_and_requires_turn_history() {
    use engine::game::coverage::build_parse_details_for_face;
    use engine::game::quantity::trigger_definition_is_cast_stable_for_pre_cast;
    use engine::types::ability::TypedFilter;
    let db = shared_card_db().expect("integration card database");
    let mut face = db.get_face_by_name("Crawling Sensation").unwrap().clone();
    assert_eq!(
        face.triggers[1].event_occurrence,
        Some(EventOccurrence::FirstEachTurn)
    );
    let mut matcher = TriggerDefinition::new(TriggerMode::ChangesZoneAll);
    matcher.batched = true;
    matcher.destination = Some(Zone::Graveyard);
    matcher.valid_card = Some(TargetFilter::Typed(TypedFilter::land()));
    for (occurrence, expected, stable) in [
        (
            Some(EventOccurrence::FirstEachTurn),
            Some("first each turn"),
            false,
        ),
        (Some(EventOccurrence::Any), None, true),
        (None, None, true),
    ] {
        face.triggers[1].event_occurrence = occurrence;
        let items = build_parse_details_for_face(&face);
        assert_eq!(items.len(), 2);
        let value = items[1]
            .details
            .iter()
            .find(|(key, _)| key == "zone change occurrence");
        assert_eq!(value.map(|(_, v)| v.as_str()), expected);
        matcher.event_occurrence = occurrence;
        assert_eq!(
            trigger_definition_is_cast_stable_for_pre_cast(&matcher),
            stable
        );
    }
}

// No printed first-event observer uses these alternate matcher shapes.
// Keep Sensation's token effect and vary only the event's subject or clause.
#[test]
fn sensation_first_event_uses_the_effective_clause_and_subject() {
    use engine::types::ability::TypedFilter;
    let db = shared_card_db().expect("integration card database");
    let printed = &db.get_face_by_name("Crawling Sensation").unwrap().triggers[1];
    let mut clause = printed.clone();
    clause.zone_change_clauses = vec![ZoneChangeClause {
        origin: OriginConstraint::Any,
        destination: None,
        destination_constraint: OriginConstraint::Equals(Zone::Graveyard),
        valid_card: printed.valid_card.clone(),
    }];
    clause.origin = Some(Zone::Library);
    clause.destination = Some(Zone::Exile);
    clause.valid_card = Some(TargetFilter::Typed(TypedFilter::creature()));
    let mut land = printed.clone();
    land.valid_card = Some(TargetFilter::Typed(TypedFilter::land()));
    for definition in [clause, land] {
        for prior in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            let watcher = scenario.add_creature(P0, "Watcher", 2, 2).id();
            let [(first, rain), (second, next_rain)] = std::array::from_fn(|_| {
                (
                    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db),
                    scenario.add_real_card(P0, "Stone Rain", Zone::Hand, db),
                )
            });
            let mut runner = scenario.build();
            if prior {
                add_mana(&mut runner, P0, ManaType::Red, 3);
                cast_until_resolved(&mut runner, rain, &[first]);
                assert_settled(&runner);
                assert!(runner.state().graveyard_of(P0).contains(&first));
            }
            runner
                .state_mut()
                .objects
                .get_mut(&watcher)
                .unwrap()
                .push_printed_trigger(definition.clone());
            add_mana(&mut runner, P0, ManaType::Red, 3);
            cast_until_resolved(&mut runner, next_rain, &[second]);
            assert!(runner.state().graveyard_of(P0).contains(&second));
            // CR 603.2c: only the first matching arrival qualifies.
            let expected = usize::from(!prior);
            assert_teysa_triggers(&mut runner, &[watcher][..expected]);
            drain_to_optional_or_priority(&mut runner);
            assert_insects(&runner, expected);
        }
    }
}

#[test]
fn sensation_first_event_follows_the_controller_and_resets_each_turn() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sensation = scenario.add_real_card(P1, "Crawling Sensation", Zone::Battlefield, db);
    let steal = scenario.add_real_card(P0, "Steal Enchantment", Zone::Hand, db);
    let stones = std::array::from_fn::<_, 5, _>(|_| {
        scenario.add_real_card(P0, "Millstone", Zone::Battlefield, db)
    });
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    for (index, stone) in stones.into_iter().enumerate() {
        if index == 2 {
            add_mana(&mut runner, P0, ManaType::Blue, 2);
            cast_until_resolved(&mut runner, steal, &[sensation]);
            assert_settled(&runner);
        } else if index == 4 {
            runner.advance_to_upkeep();
            assert_eq!(runner.state().active_player, P1);
            assert_eq!(runner.state().phase, Phase::Upkeep);
            assert_settled(&runner);
        }
        // CR 109.5 + CR 603.2c: each controller's first group of two lands
        // qualifies, and only the active turn's earlier groups matter.
        let player = if index < 2 { P1 } else { P0 };
        assert_eq!(runner.state().objects[&sensation].controller, player);
        let before = runner.state().graveyard_of(player).len();
        add_mana(&mut runner, P0, ManaType::Colorless, 2);
        activate_millstone_until_resolved(&mut runner, stone, player);
        assert_eq!(runner.state().graveyard_of(player).len(), before + 2);
        if index % 2 == 0 {
            assert_eq!(runner.state().stack.len(), 1);
            assert_eq!(runner.state().stack[0].source_id, sensation);
            assert_eq!(runner.state().stack[0].controller, player);
            drain_to_optional_or_priority(&mut runner);
        }
        assert_settled(&runner);
        let insects = runner
            .state()
            .battlefield
            .iter()
            .map(|id| &runner.state().objects[id])
            .filter(|o| o.is_token && o.controller == player && o.card_types.subtypes == ["Insect"])
            .count();
        assert_eq!(insects, if index == 4 { 2 } else { 1 });
        if index == 0 {
            // The library snapshot is sufficient even in an older save.
            let mut save = capture_graveyard_game(&mut runner);
            let mut stripped = 0;
            for row in save["state"]["zone_changes_this_turn"]
                .as_array_mut()
                .unwrap()
            {
                if row["from_zone"] == "Library" && row["to_zone"] == "Graveyard" {
                    assert!(row
                        .as_object_mut()
                        .unwrap()
                        .remove("trigger_source_context")
                        .unwrap()
                        .is_object());
                    stripped += 1;
                }
            }
            assert_eq!(stripped, 2);
            runner = restore_graveyard_game(save);
        }
    }
}

#[test]
fn disa_smallpox_library_of_leng_discard() {
    disa_smallpox(SmallpoxDiscard::LibraryOfLeng(true), "Lhurgoyf");
    disa_smallpox(SmallpoxDiscard::LibraryOfLeng(false), "Lhurgoyf");
}

fn answer_library_of_leng(runner: &mut GameRunner, leng: ObjectId, accept: bool) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Library of Leng, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(candidates.len(), 2);
    let decline = candidates
        .iter()
        .position(|choice| choice.description == "Decline")
        .unwrap();
    let apply = candidates
        .iter()
        .position(|choice| choice.source_id == leng && choice.description != "Decline")
        .unwrap();
    runner
        .act(GameAction::ChooseReplacement {
            index: if accept { apply } else { decline },
        })
        .unwrap();
}

fn choose_two_discards(runner: &mut GameRunner, first: ObjectId, second: ObjectId) {
    let WaitingFor::DiscardChoice {
        player,
        cards,
        count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected discard, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 2);
    assert_eq!(cards.len(), 3);
    assert!(cards.contains(&first) && cards.contains(&second));
    runner
        .act(GameAction::SelectCards {
            cards: vec![first, second],
        })
        .unwrap();
}

#[test]
fn disa_death_cloud_sees_both_discards_across_library_of_leng_offers() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let disa = scenario.add_real_card(P0, "Disa the Restless", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db);
    let leng = scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let conspiracy = scenario.add_real_card(P0, "Conspiracy", Zone::Hand, db);
    let swift = scenario.add_real_card(P0, "Swift Reconfiguration", Zone::Hand, db);
    let cloud = scenario.add_real_card(P0, "Death Cloud", Zone::Hand, db);
    let first = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let spare = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    add_mana(&mut runner, P0, ManaType::Black, 5);
    runner.cast(conspiracy).choose_option("Lhurgoyf").resolve();
    assert_settled(&runner);
    add_mana(&mut runner, P0, ManaType::White, 1);
    cast_until_resolved(&mut runner, swift, &[disa]);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&swift].attached_to,
        Some(disa.into())
    );
    add_mana(&mut runner, P0, ManaType::Black, 5);
    give_priority(&mut runner, P0);
    runner.cast(cloud).x(2).commit();
    finish_spell(&mut runner, cloud);
    choose_two_discards(&mut runner, first, second);
    answer_library_of_leng(&mut runner, leng, false);
    assert!(runner.state().graveyard_of(P0).contains(&first));
    assert_eq!(runner.state().objects[&second].zone, Zone::Hand);
    for id in [first, second] {
        assert_eq!(
            runner.state().objects[&id].card_types.subtypes,
            ["Lhurgoyf"]
        );
    }
    answer_library_of_leng(&mut runner, leng, false);
    assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
    assert!(runner.state().graveyard_of(P0).contains(&conspiracy));
    for id in [first, second] {
        assert!(runner.state().graveyard_of(P0).contains(&id));
        assert_eq!(runner.state().objects[&id].card_types.subtypes, ["Bear"]);
    }
    // CR 603.10: each Bear arrived while Conspiracy still granted Lhurgoyf.
    assert_teysa_triggers(&mut runner, &[disa, disa]);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    for id in [first, second] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&id].controller, P0);
    }
}

#[test]
fn mind_rot_counts_only_the_discard_not_redirected_by_library_of_leng() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let brood = scenario.add_real_card(P0, "Voracious Brood", Zone::Battlefield, db);
    let leng = scenario.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    let rot = scenario.add_real_card(P0, "Mind Rot", Zone::Hand, db);
    let first = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let second = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let spare = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, ManaType::Black, 3);
    cast_player_until_resolved(&mut runner, rot, P0);
    choose_two_discards(&mut runner, first, second);
    answer_library_of_leng(&mut runner, leng, true);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    runner.state_mut().capture_rng_word_pos();
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let mut runner = restore_graveyard_game(save);
    answer_library_of_leng(&mut runner, leng, false);
    assert_eq!(runner.state().objects[&spare].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&first].zone, Zone::Library);
    assert!(runner.state().graveyard_of(P0).contains(&second));
    assert_teysa_triggers(&mut runner, &[brood]);
    drain_to_optional_or_priority(&mut runner);
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&brood]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1)
    );
}
