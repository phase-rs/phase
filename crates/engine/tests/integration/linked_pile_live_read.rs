//! The linked pile ("cards exiled with ~") is read when the effect is applied
//! (CR 608.2h), by the exact source incarnation only (CR 400.7), and "other"
//! after an exile in the same chain still excludes the card just exiled
//! (CR 608.2c).
//!
//! Printed cards, verbatim Oracle text (card-data.json of the base export):
//!   Mysterious Limousine {3}{W}{W}, Artifact - Vehicle 4/4: "Whenever this Vehicle
//!   enters or attacks, exile up to one other target creature until this Vehicle
//!   leaves the battlefield. If a creature is put into exile this way, return each
//!   other card exiled with this Vehicle to the battlefield under its owner's
//!   control.\nCrew 2"
//!   Mimic Vat {3}, Artifact: "Imprint - Whenever a nontoken creature dies, you may
//!   exile that card. If you do, return each other card exiled with this artifact to
//!   its owner's graveyard.\n{3}, {T}: Create a token that's a copy of a card exiled
//!   with this artifact. It gains haste. Exile it at the beginning of the next end
//!   step."
//!   Panharmonicon {4}, Artifact: "If an artifact or creature entering causes a
//!   triggered ability of a permanent you control to trigger, that ability triggers
//!   an additional time."
//!   Bishop of Binding {3}{W}, Creature - Vampire Cleric 1/1: "When this creature
//!   enters, exile target creature an opponent controls until this creature leaves
//!   the battlefield.\nWhenever this creature attacks, target Vampire gets +X/+X
//!   until end of turn, where X is the power of the exiled card."
//!   Cloudshift {W}, Instant: "Exile target creature you control, then return that
//!   card to the battlefield under your control."
//!   Wrath of God {2}{W}{W}, Sorcery: "Destroy all creatures. They can't be
//!   regenerated."
//!   Murder {1}{B}{B}, Instant: "Destroy target creature."

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ExileLinkKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MYSTERIOUS_LIMOUSINE: &str = "Whenever this Vehicle enters or attacks, exile up to one other target creature until this Vehicle leaves the battlefield. If a creature is put into exile this way, return each other card exiled with this Vehicle to the battlefield under its owner's control.\nCrew 2";
const MIMIC_VAT: &str = "Imprint \u{2014} Whenever a nontoken creature dies, you may exile that card. If you do, return each other card exiled with this artifact to its owner's graveyard.\n{3}, {T}: Create a token that's a copy of a card exiled with this artifact. It gains haste. Exile it at the beginning of the next end step.";
const PANHARMONICON: &str = "If an artifact or creature entering causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.";
const BISHOP_OF_BINDING: &str = "When this creature enters, exile target creature an opponent controls until this creature leaves the battlefield.\nWhenever this creature attacks, target Vampire gets +X/+X until end of turn, where X is the power of the exiled card.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const WRATH_OF_GOD: &str = "Destroy all creatures. They can't be regenerated.";

mod imprint_copy {
    use super::*;
    use engine::ai_support::{activation_block_reasons, legal_actions, legal_actions_full};
    use engine::game::game_object::{
        CharacteristicTriggerSlot, ExileSupplier, LinkedAbilitySource, PairedExileSupplier,
    };
    use engine::game::players::linked_exile_cards_for_supplier;
    use engine::game::zones::move_to_zone;
    use engine::types::ability::{
        AbilityBlockKind, AbilityCost, CharacteristicSetRef, EffectKind,
        TriggerDefinitionOccurrenceRef,
    };
    use engine::types::events::{BoundActivationCost, GameEvent};
    use engine::types::game_state::{CastPaymentMode, StackEntryKind};
    use engine::types::mana::{ManaCost, ManaType, ManaUnit};
    use engine::types::player::PlayerId;

    const PORTAL: &str = "Imprint — When this artifact enters, you may exile an artifact card from your hand.\n{X}, {T}: Create a token that's a copy of the exiled card. X is the mana value of that card.";
    const FOUNDRY: &str = "Imprint — When this artifact enters, you may exile a creature card from your hand.\n{X}, {T}: Create a token that's a copy of the exiled card. X is the mana value of that card.";
    const FIELD: &str =
        "Activated abilities cost {2} more to activate unless they're mana abilities.";
    const POWER: &str = "Enchant artifact\nEnchanted artifact's activated abilities cost {2} less to activate. This effect can't reduce the mana in that cost to less than one mana.";
    const UNBOUND: &str = "Whenever you cast a permanent spell with a mana cost that contains {X}, double the value of X.\nWhenever you cast an instant or sorcery spell or activate an ability, if that spell's mana cost or that ability's activation cost contains {X}, copy that spell or ability. You may choose new targets for the copy.";

    fn printed_donor(s: &mut GameScenario, value: u32) -> ObjectId {
        let (name, toughness, oracle) = match value {
            0 => ("Ornithopter", 2, "Flying"),
            2 => ("Spellskite", 4, "{U/P}: Change a target of target spell or ability to this creature. ({U/P} can be paid with either {U} or 2 life.)"),
            _ => panic!("no fixture for mana value {value}"),
        };
        s.add_creature_to_hand_from_oracle(P0, name, 0, toughness, oracle)
            .as_artifact_creature()
            .with_mana_cost(ManaCost::generic(value))
            .id()
    }

    fn board() -> GameScenario {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            scenario.with_mana_pool(
                player,
                (0..32)
                    .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
                    .collect(),
            );
        }
        // A second eligible card keeps SelectCards observable on every accepted imprint.
        donor(&mut scenario, "Spare", 1);
        scenario
    }

    fn donor(scenario: &mut GameScenario, name: &str, cost: u32) -> ObjectId {
        scenario
            .add_creature_to_hand(P0, name, 2, 2)
            .as_artifact_creature()
            .with_mana_cost(ManaCost::generic(cost))
            .id()
    }

    fn cast_to_etb(r: &mut GameRunner, source: ObjectId) {
        r.cast(source).commit();
        for _ in 0..8 {
            if let WaitingFor::OrderTriggers { triggers, .. } = &r.state().waiting_for {
                r.act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .unwrap();
                continue;
            }
            if r.state().stack.back().is_some_and(|e| {
                e.source_id == source && matches!(e.kind, StackEntryKind::TriggeredAbility { .. })
            }) {
                return;
            }
            r.act(GameAction::PassPriority).unwrap();
        }
        panic!("the cast did not place its ETB");
    }

    fn imprint(r: &mut GameRunner, source: ObjectId, card: Option<ObjectId>) {
        r.resolve_top();
        assert!(
            matches!(r.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == source)
        );
        r.act(GameAction::DecideOptionalEffect {
            accept: card.is_some(),
        })
        .unwrap();
        if let Some(card) = card {
            assert!(
                matches!(&r.state().waiting_for, WaitingFor::EffectZoneChoice { player: P0, source_id, cards, zone: Zone::Hand, destination: Some(Zone::Exile), .. } if *source_id == source && cards.contains(&card)),
                "{:?}",
                r.state().waiting_for
            );
            r.act(GameAction::SelectCards { cards: vec![card] })
                .unwrap();
            assert_eq!(r.state().objects[&card].zone, Zone::Exile);
        }
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    }

    fn activation(source: ObjectId, payment_mode: CastPaymentMode) -> GameAction {
        GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode,
        }
    }

    fn offered(r: &GameRunner, source: ObjectId) -> bool {
        legal_actions(r.state()).contains(&activation(source, CastPaymentMode::Auto))
    }

    fn assert_paid_copy(r: &GameRunner, source: ObjectId, x: u32) {
        assert!(r.state().objects[&source].tapped);
        let player = r.state().objects[&source].controller;
        let record = r.state().abilities_activated_this_turn_by_player[&player]
            .back()
            .unwrap();
        assert_eq!(record.source, source);
        let BoundActivationCost::Cost(cost) = &record.activation_cost else {
            panic!("activation record must carry the printed cost");
        };
        let AbilityCost::Composite { costs } = cost.as_ref() else {
            panic!("record must include both mana and tap");
        };
        assert!(costs.iter().any(
            |c| matches!(c, AbilityCost::ManaDynamic { printed: Some(mana), .. } if mana.has_x())
        ));
        assert!(costs.contains(&AbilityCost::Tap));
        assert_eq!(
            Some(cost.as_ref()),
            r.state().objects[&source].abilities[0].cost.as_ref()
        );
        assert!(r.state().stack.iter().any(|entry| matches!(&entry.kind,
            StackEntryKind::ActivatedAbility { source_id, ability } if *source_id == source && ability.chosen_x == Some(x))));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    }

    fn announce_copy(r: &mut GameRunner, source: ObjectId, x: u32, price: usize) {
        let player = usize::from(r.state().objects[&source].controller.0);
        let before = r.state().players[player].mana_pool.total();
        assert!(offered(r, source));
        r.act(activation(source, CastPaymentMode::Auto)).unwrap();
        if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert_paid_copy(r, source, x);
        assert_eq!(before - r.state().players[player].mana_pool.total(), price);
    }

    fn assert_undefined(r: &mut GameRunner, source: ObjectId) {
        assert!(!offered(r, source));
        assert!(!activation_block_reasons(r.state()).contains_key(&source));
        let before = r.state().players[0].mana_pool.total();
        for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
            assert!(matches!(
                r.act(activation(source, mode)),
                Err(engine::game::engine::EngineError::ActionNotAllowed(_))
            ));
            assert!(!r.state().objects[&source].tapped);
            assert_eq!(r.state().players[0].mana_pool.total(), before);
            assert!(r.state().stack.is_empty() && r.state().pending_cast.is_none());
        }
    }

    fn finish_copy(
        r: &mut GameRunner,
        source: ObjectId,
        controller: PlayerId,
        expected: &[ObjectId],
    ) {
        let mut resolved = false;
        for _ in 0..8 {
            if r.state().stack.is_empty() {
                break;
            }
            for event in r.act(GameAction::PassPriority).unwrap().events {
                assert!(!matches!(event, GameEvent::SpellCast { .. }));
                resolved |= matches!(event, GameEvent::EffectResolved { kind: EffectKind::CopyTokenOf, source_id, .. } if source_id == source);
            }
        }
        assert!(resolved);
        assert!(
            r.state().stack.is_empty()
                && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        );
        let tokens: Vec<_> = r
            .state()
            .objects
            .values()
            .filter(|o| o.is_token && o.zone == Zone::Battlefield)
            .collect();
        assert_eq!(tokens.len(), expected.len());
        assert!(tokens.iter().all(|token| expected
            .iter()
            .any(|id| token.name == r.state().objects[id].name)));
        for id in expected {
            let donor = &r.state().objects[id];
            assert_eq!(donor.zone, Zone::Exile);
            let token = tokens
                .iter()
                .find(|t| t.name == donor.name)
                .expect("matching donor");
            assert_eq!(token.mana_cost, donor.mana_cost);
            assert_eq!(token.keywords, donor.keywords);
            assert_eq!(token.abilities, donor.abilities);
            assert_eq!(token.controller, controller);
        }
    }

    #[test]
    fn printed_imprints_read_only_the_selected_source_after_control_changes() {
        for (name, text) in [("Prototype Portal", PORTAL), ("Soul Foundry", FOUNDRY)] {
            let mut s = board();
            let first = s
                .add_artifact_to_hand_from_oracle(P0, name, text)
                .with_mana_cost(ManaCost::generic(4))
                .id();
            let sibling = s
                .add_artifact_to_hand_from_oracle(P0, name, text)
                .with_mana_cost(ManaCost::generic(4))
                .id();
            let a = s.add_creature_to_hand(P0, "Circuit Mender", 2, 3)
                .as_artifact_creature()
                .from_oracle_text("When this creature enters, you gain 2 life.\nWhen this creature leaves the battlefield, draw a card.")
                .with_mana_cost(ManaCost::generic(3)).id();
            let b = donor(&mut s, "Sibling donor", 1);
            let seize = s.add_spell_to_hand(P1, "Word of Seizing", true)
                .from_oracle_text_with_keywords(&["Split second"],
                    "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nUntap target permanent and gain control of it until end of turn. It gains haste until end of turn.")
                .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}{R}")).id();
            for _ in 0..2 {
                s.add_basic_land(P1, ManaColor::Red);
            }
            let mut r = s.build();
            let mut cast_control = GameRunner::from_state(r.state().clone());
            let cast = cast_control.cast(a).resolve();
            assert!(cast.events().iter().any(
                |event| matches!(event, GameEvent::SpellCast { object_id, .. } if *object_id == a)
            ));
            cast.assert_life_delta(P0, 2);
            cast_to_etb(&mut r, first);
            imprint(&mut r, first, Some(a));
            cast_to_etb(&mut r, sibling);
            let mut declined = GameRunner::from_state(r.state().clone());
            imprint(&mut declined, sibling, None);
            assert!(declined.state().stack.is_empty());
            assert!(!declined
                .state()
                .exile_links
                .iter()
                .any(|link| link.source_id == sibling));
            assert_undefined(&mut declined, sibling);
            imprint(&mut r, sibling, Some(b));
            for (source, id) in [(first, a), (sibling, b)] {
                assert!(r.state().exile_links.iter().any(|l| l.source_id == source
                    && l.exiled_id == id
                    && matches!(
                        l.supplier,
                        Some(ExileSupplier::Paired(PairedExileSupplier {
                            slot: Some(CharacteristicTriggerSlot::Printed {
                                printed_index: 0,
                                ..
                            }),
                            ..
                        }))
                    )));
            }
            assert_eq!(r.state().objects[&first].controller, P0);
            r.act(GameAction::PassPriority).unwrap();
            r.cast(seize).target_object(first).resolve();
            assert_eq!(r.state().objects[&first].controller, P1);
            assert_eq!(r.state().objects[&a].owner, P0);
            assert_eq!(r.state().objects[&sibling].controller, P0);
            r.act(GameAction::PassPriority).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            ));
            let casts_before_copy = r.state().spells_cast_this_turn_by_player.clone();
            let mut short = GameRunner::from_state(r.state().clone());
            short.state_mut().players[1].mana_pool.clear();
            assert!(!offered(&short, first));
            assert!(activation_block_reasons(short.state())[&first]
                .iter()
                .any(|e| e.ability_index == 0
                    && e.reason.kind == AbilityBlockKind::CostNotPayableNow));
            announce_copy(&mut r, first, 3, 3);
            let mut lost = GameRunner::from_state(r.state().clone());
            move_to_zone(lost.state_mut(), a, Zone::Graveyard, &mut vec![]);
            assert_eq!(lost.state().objects[&b].zone, Zone::Exile);
            finish_copy(&mut lost, first, P1, &[]);
            let life_before_copy = r.state().players[1].life;
            finish_copy(&mut r, first, P1, &[a]);
            assert_eq!(r.state().players[1].life, life_before_copy + 2);
            assert_eq!(r.state().spells_cast_this_turn_by_player, casts_before_copy);
        }
    }

    #[test]
    fn flourishing_copies_each_printed_activation_at_its_defined_x() {
        for (name, oracle) in [("Prototype Portal", PORTAL), ("Soul Foundry", FOUNDRY)] {
            for x in [0, 2] {
                let mut s = board();
                let source = s
                    .add_artifact_to_hand_from_oracle(P0, name, oracle)
                    .with_mana_cost(ManaCost::generic(4))
                    .id();
                let flourishing = s
                    .add_enchantment_from_oracle(P0, "Unbound Flourishing", UNBOUND)
                    .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
                    .id();
                let card = printed_donor(&mut s, x);
                let mut r = s.build();
                cast_to_etb(&mut r, source);
                imprint(&mut r, source, Some(card));
                announce_copy(&mut r, source, x, x as usize);
                assert_eq!(r.state().stack.len(), 2);
                assert!(matches!(r.state().stack.back().unwrap().kind,
                    StackEntryKind::TriggeredAbility { source_id, .. } if source_id == flourishing));
                r.act(GameAction::PassPriority).unwrap();
                r.act(GameAction::PassPriority).unwrap();
                assert_eq!(r.state().stack.len(), 2);
                assert!(r.state().stack.iter().all(|entry| matches!(&entry.kind,
                    StackEntryKind::ActivatedAbility { source_id, ability } if *source_id == source && ability.chosen_x == Some(x))));
                finish_copy(&mut r, source, P0, &[card, card]);
                assert_eq!(
                    r.state().abilities_activated_this_turn_by_player[&P0].len(),
                    1
                );
            }
        }
    }

    #[test]
    fn every_defined_x_and_the_other_printed_shards_are_paid() {
        let mut s = board();
        // No printed card combines this linked price with repeated X and a colored shard.
        // Prototype Portal is the nearest printed example, with a single {X} and {T}.
        let oracle = PORTAL.replace("{X}, {T}", "{X}{X}{1}{G}, {T}");
        let source = s
            .add_artifact_to_hand_from_oracle(P0, "Replication Engine", &oracle)
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let card = printed_donor(&mut s, 2);
        let mut r = s.build();
        cast_to_etb(&mut r, source);
        imprint(&mut r, source, Some(card));
        assert!(
            !offered(&r, source),
            "the white pool cannot pay the green shard"
        );
        let _ = r.state_mut().add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        );
        announce_copy(&mut r, source, 2, 6);
        finish_copy(&mut r, source, P0, &[card]);
    }

    #[test]
    fn walking_ballistas_off_stack_x_supplies_a_defined_zero() {
        let mut s = board();
        let source = s
            .add_artifact_to_hand_from_oracle(P0, "Prototype Portal", PORTAL)
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let card = s.add_creature_to_hand_from_oracle(P0, "Walking Ballista", 0, 0,
            "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.")
            .as_artifact_creature().with_mana_cost(parse_mtgjson_mana_cost("{X}{X}")).id();
        let mut r = s.build();
        cast_to_etb(&mut r, source);
        imprint(&mut r, source, Some(card));
        r.state_mut().players[0].mana_pool.clear();
        announce_copy(&mut r, source, 0, 0);
        r.act(GameAction::PassPriority).unwrap();
        let events = r.act(GameAction::PassPriority).unwrap().events;
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::TokenCreated { source_id, name, .. }
            if *source_id == source && name == "Walking Ballista")
        ));
        assert!(r.state().stack.is_empty());
        assert!(!r
            .state()
            .objects
            .values()
            .any(|o| o.is_token && o.zone == Zone::Battlefield));
    }

    #[test]
    fn power_artifact_applies_its_floor_to_the_defined_cost() {
        let mut s = board();
        let source = s
            .add_artifact_to_hand_from_oracle(P0, "Prototype Portal", PORTAL)
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let aura = s
            .add_spell_to_hand(P0, "Power Artifact", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(parse_mtgjson_mana_cost("{U}{U}"))
            .from_oracle_text_with_keywords(&["enchant"], POWER)
            .id();
        let card = printed_donor(&mut s, 2);
        let mut r = s.build();
        cast_to_etb(&mut r, source);
        for accept in [false, true] {
            let mut branch = GameRunner::from_state(r.state().clone());
            imprint(&mut branch, source, accept.then_some(card));
            for _ in 0..2 {
                let _ = branch.state_mut().add_mana_to_pool(
                    P0,
                    ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
                );
            }
            branch.cast(aura).target_object(source).resolve();
            assert_eq!(
                branch.state().objects[&aura].attached_to,
                Some(source.into())
            );
            if accept {
                announce_copy(&mut branch, source, 2, 1);
                finish_copy(&mut branch, source, P0, &[card]);
            } else {
                assert_undefined(&mut branch, source);
            }
        }
    }

    #[test]
    fn manual_payment_restores_the_taxed_total_and_reads_the_donor_again_at_resolution() {
        use engine::types::casting_costs::ActivationCostLock;
        use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization};

        for x in [0, 2] {
            let mut s = board();
            let source = s
                .add_artifact_to_hand_from_oracle(P0, "Soul Foundry", FOUNDRY)
                .with_mana_cost(ManaCost::generic(4))
                .id();
            s.add_enchantment_from_oracle(P1, "Suppression Field", FIELD)
                .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"));
            let land = s.add_basic_land(P0, ManaColor::White);
            let card = printed_donor(&mut s, x);
            let mut r = s.build();
            cast_to_etb(&mut r, source);
            imprint(&mut r, source, Some(card));
            let total = x + 2;
            let mut auto = GameRunner::from_state(r.state().clone());
            announce_copy(&mut auto, source, x, total as usize);
            finish_copy(&mut auto, source, P0, &[card]);

            r.state_mut().players[0].mana_pool.clear();
            for _ in 1..total {
                let _ = r.state_mut().add_mana_to_pool(
                    P0,
                    ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
                );
            }
            assert!(offered(&r, source));
            r.act(activation(source, CastPaymentMode::Manual)).unwrap();
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            assert!(r.act(GameAction::ChooseX { value: 1 }).is_err());
            let saved =
                serde_json::to_vec(&PersistedGameState::capture(r.state().clone())).unwrap();
            for lose_donor in [false, true] {
                let restored = serde_json::from_slice::<PersistedGameState>(&saved)
                    .unwrap()
                    .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                    .unwrap()
                    .finalize_after_rehydration(|_| Ok(()))
                    .unwrap();
                let mut branch = GameRunner::from_state(restored);
                let pending = branch.state().pending_cast.as_ref().unwrap();
                let snapshot = pending.activation_cost_snapshot.as_ref().unwrap();
                assert!(matches!(snapshot.lock, ActivationCostLock::Locked { .. }));
                assert_eq!(snapshot.defined_x, Some(x));
                assert_eq!(pending.cost.mana_value(), total);
                assert!(branch.state().stack.is_empty());
                // Fault-inject donor loss in one saved window to discriminate
                // the locked price from the later resolution-time donor read.
                if lose_donor {
                    move_to_zone(branch.state_mut(), card, Zone::Graveyard, &mut vec![]);
                }
                let (_, _, actions) = legal_actions_full(branch.state());
                let tap = actions[&land]
                    .iter()
                    .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
                    .unwrap();
                assert_eq!(
                    branch.state().players[0].mana_pool.total(),
                    (total - 1) as usize
                );
                branch.act(tap.clone()).unwrap();
                branch.act(GameAction::PassPriority).unwrap();
                assert!(branch.state().objects[&land].tapped);
                assert_paid_copy(&branch, source, x);
                assert!(branch.state().players[0].mana_pool.is_empty());
                let expected = if lose_donor {
                    &[][..]
                } else {
                    std::slice::from_ref(&card)
                };
                finish_copy(&mut branch, source, P0, expected);
            }
        }
    }

    #[test]
    fn two_characteristic_suppliers_on_one_source_keep_separate_imprints() {
        let mut s = board();
        let source = s
            .add_artifact_to_hand_from_oracle(P0, "Prototype Portal", PORTAL)
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let cards = [
            donor(&mut s, "Printed slot zero", 2),
            donor(&mut s, "Printed slot one", 3),
        ];
        let mut r = s.build();
        let object = r.state_mut().objects.get_mut(&source).unwrap();
        // Synthetic second printed slot: a real Prototype Portal has only one.
        // A copied ETB would reuse that slot and could not exercise this distinction.
        let other_trigger = object.base_trigger_definitions[0].clone();
        object.push_printed_trigger(other_trigger);
        cast_to_etb(&mut r, source);
        assert_eq!(r.state().stack.len(), 2);
        for _ in 0..2 {
            let entry = r.state().stack.back().unwrap().ability().unwrap();
            let occurrence = &entry.trigger_definition_ref.as_ref().unwrap().occurrence;
            let TriggerDefinitionOccurrenceRef::Printed { printed_index, .. } = occurrence else {
                panic!("expected printed supplier")
            };
            let id = cards[*printed_index];
            imprint(&mut r, source, Some(id));
        }
        for (index, id) in cards.iter().enumerate() {
            assert!(r.state().exile_links.iter().any(|l| l.source_id == source && l.exiled_id == *id && matches!(l.supplier, Some(ExileSupplier::Paired(PairedExileSupplier {slot: Some(CharacteristicTriggerSlot::Printed { printed_index, .. }), .. })) if printed_index == index)));
        }
        announce_copy(&mut r, source, 2, 2);
        finish_copy(&mut r, source, P0, &[cards[0]]);
    }

    #[test]
    fn copied_etb_writes_two_donors_and_activation_reads_them_at_resolution() {
        let mut s = board();
        let portal = s
            .add_artifact_to_hand_from_oracle(P0, "Prototype Portal", PORTAL)
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let resonator = s.add_artifact_from_oracle(P0, "Strionic Resonator",
            r#"{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words "when," "whenever," or "at.")"#)
            .with_mana_cost(ManaCost::generic(2)).id();
        let a = donor(&mut s, "First choice", 2);
        let b = donor(&mut s, "Second choice", 3);
        let mut r = s.build();
        cast_to_etb(&mut r, portal);
        let etb = r.state().stack.back().unwrap().id;
        r.act(GameAction::ActivateAbility {
            source_id: resonator,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        for _ in 0..10 {
            if r.state().stack.len() == 2 && r.state().stack.iter().all(|e| e.source_id == portal) {
                break;
            }
            let action = match r.state().waiting_for {
                WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                    targets: vec![TargetRef::Object(etb)],
                },
                WaitingFor::OptionalEffectChoice { source_id, .. } if source_id == resonator => {
                    GameAction::DecideOptionalEffect { accept: false }
                }
                WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. } => {
                    GameAction::PassPriority
                }
                ref other => panic!("unexpected Resonator prompt {other:?}"),
            };
            r.act(action).unwrap();
        }
        assert_eq!(r.state().stack.len(), 2);
        assert!(r.state().stack.iter().all(|e| e.source_id == portal));
        imprint(&mut r, portal, Some(a));
        imprint(&mut r, portal, Some(b));
        let links: Vec<_> = r
            .state()
            .exile_links
            .iter()
            .filter(|l| l.source_id == portal)
            .cloned()
            .collect();
        assert_eq!(links.len(), 2);
        assert!(links[0].supplier.is_some());
        assert_eq!(links[0].supplier, links[1].supplier);
        // Inject a duplicate record for one real exile. Each card contributes
        // its mana value and its token exactly once even with redundant records.
        r.state_mut().exile_links.push(links[0].clone());
        let mut reentered = GameRunner::from_state(r.state().clone());
        move_to_zone(reentered.state_mut(), a, Zone::Graveyard, &mut vec![]);
        move_to_zone(reentered.state_mut(), a, Zone::Exile, &mut vec![]);
        announce_copy(&mut reentered, portal, 3, 3);
        finish_copy(&mut reentered, portal, P0, &[b]);
        announce_copy(&mut r, portal, 5, 5);
        let mut unchanged = GameRunner::from_state(r.state().clone());
        finish_copy(&mut unchanged, portal, P0, &[a, b]);
        move_to_zone(r.state_mut(), a, Zone::Graveyard, &mut vec![]);
        move_to_zone(r.state_mut(), a, Zone::Exile, &mut vec![]);
        finish_copy(&mut r, portal, P0, &[b]);
    }

    #[test]
    fn activation_survives_blink_and_ignores_the_successors_imprint() {
        let mut s = board();
        let portal = s
            .add_artifact_to_hand_from_oracle(P0, "Prototype Portal", PORTAL)
            .with_mana_cost(ManaCost::generic(4))
            .id();
        let island = s.add_basic_land(P0, ManaColor::Blue);
        let blink = s.add_spell_to_hand_from_oracle(P0, "Ghostly Flicker", true,
            "Exile two target artifacts, creatures, and/or lands you control, then return those cards to the battlefield under your control.")
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}")).id();
        let old = donor(&mut s, "Old donor", 2);
        let new = donor(&mut s, "New donor", 3);
        let mut r = s.build();
        cast_to_etb(&mut r, portal);
        imprint(&mut r, portal, Some(old));
        announce_copy(&mut r, portal, 2, 2);
        let incarnation = r.state().objects[&portal].incarnation;
        let land_incarnation = r.state().objects[&island].incarnation;
        r.cast(blink)
            .decline_optional()
            .target_objects(&[portal, island])
            .commit();
        for _ in 0..8 {
            if r.state().objects[&portal].incarnation != incarnation {
                break;
            }
            r.act(GameAction::PassPriority).unwrap();
        }
        assert_ne!(r.state().objects[&portal].incarnation, incarnation);
        assert_ne!(r.state().objects[&island].incarnation, land_incarnation);
        assert_eq!(r.state().objects[&island].zone, Zone::Battlefield);
        imprint(&mut r, portal, Some(new));
        assert_eq!(r.state().stack.len(), 1);
        let mut lost = GameRunner::from_state(r.state().clone());
        move_to_zone(lost.state_mut(), old, Zone::Graveyard, &mut vec![]);
        move_to_zone(lost.state_mut(), old, Zone::Exile, &mut vec![]);
        finish_copy(&mut lost, portal, P0, &[]);
        finish_copy(&mut r, portal, P0, &[old]);
    }

    #[test]
    fn exile_cost_copies_its_paid_card_instead_of_the_etbs_card() {
        use engine::types::ability::{Effect, TargetFilter};
        let mut s = board();
        // Synthetic hybrid: Prototype Portal supplies an ETB imprint, while
        // Dollhouse of Horrors supplies the activation's graveyard exile cost.
        // Both donors must be present to distinguish their copy operands.
        let source = s.add_artifact_to_hand_from_oracle(P0, "Graveyard Matrix",
            "When this artifact enters, you may exile an artifact card from your hand.\nExile a creature card from your graveyard: Create a token that's a copy of the exiled card.")
            .with_mana_cost(ManaCost::generic(2)).id();
        let previous = donor(&mut s, "ETB card", 1);
        let paid = donor(&mut s, "Paid card", 3);
        let other = donor(&mut s, "Other graveyard card", 2);
        let mut r = s.build();
        for id in [paid, other] {
            move_to_zone(r.state_mut(), id, Zone::Graveyard, &mut vec![]);
        }
        cast_to_etb(&mut r, source);
        imprint(&mut r, source, Some(previous));
        assert!(matches!(
            &*r.state().objects[&source].abilities[0].effect,
            Effect::CopyTokenOf {
                target: TargetFilter::CostPaidObject,
                ..
            }
        ));
        r.act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::PayCost {choices, ..} if choices.contains(&paid) && choices.contains(&other))
        );
        r.act(GameAction::SelectCards { cards: vec![paid] })
            .unwrap();
        assert_eq!(r.state().objects[&other].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&previous].zone, Zone::Exile);
        assert_eq!(r.state().stack.back().unwrap().source_id, source);
        finish_copy(&mut r, source, P0, &[paid]);
    }

    #[test]
    fn copied_permanents_paused_imprint_writes_after_loss_of_copy_effect_or_departure() {
        let mut s = board();
        let portal = s
            .add_artifact_from_oracle(P0, "Prototype Portal", PORTAL)
            .id();
        let steel = s
            .add_artifact_to_hand_from_oracle(
                P0,
                "Sculpting Steel",
                "You may have this artifact enter as a copy of any artifact on the battlefield.",
            )
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let card = donor(&mut s, "Chosen donor", 2);
        let mut r = s.build();
        // The inline Oracle fixture lacks the printed identity carried by database-backed cards.
        let face = engine::types::card::PrintedCardRef {
            oracle_id: "7f3b6c25-b855-4ea5-a8ad-d954a6cdffb7".into(),
            face_name: "Prototype Portal".into(),
        };
        let model = r.state_mut().objects.get_mut(&portal).unwrap();
        model.base_printed_ref = Some(face.clone());
        model.printed_ref = Some(face);
        r.cast(steel).replacement_choice(0).resolve();
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::CopyTargetChoice { source_id, valid_targets, .. } if *source_id == steel && valid_targets.contains(&portal))
        );
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(portal)),
        })
        .unwrap();
        let ability = r.state().stack.back().unwrap().ability().unwrap();
        let definition = ability.trigger_definition_ref.as_ref().unwrap();
        let TriggerDefinitionOccurrenceRef::CopiedValue {
            copy_effect,
            copied_slot,
            ..
        } = definition.occurrence
        else {
            panic!("copied ETB expected")
        };
        let reader = PairedExileSupplier {
            pair: LinkedAbilitySource {
                creator: definition.source,
                characteristic_set: CharacteristicSetRef::Copied(copy_effect),
            },
            slot: Some(CharacteristicTriggerSlot::CopiedValue { copied_slot }),
        };
        assert!(r.state().objects[&steel].base_abilities.is_empty());
        let mut current = GameRunner::from_state(r.state().clone());
        imprint(&mut current, steel, Some(card));
        announce_copy(&mut current, steel, 2, 2);
        finish_copy(&mut current, steel, P0, &[card]);
        for departed in [false, true] {
            let mut branch = GameRunner::from_state(r.state().clone());
            if departed {
                move_to_zone(branch.state_mut(), steel, Zone::Graveyard, &mut vec![]);
            } else {
                branch
                    .state_mut()
                    .transient_continuous_effects
                    .retain(|effect| effect.affected_recipient != Some(reader.pair.creator));
                engine::game::layers::evaluate_layers(branch.state_mut());
            }
            assert!(branch.state().objects[&steel].abilities.is_empty());
            imprint(&mut branch, steel, Some(card));
            assert!(branch.state().stack.is_empty());
            let pile = linked_exile_cards_for_supplier(branch.state(), reader);
            assert_eq!(pile.len(), 1);
            assert_eq!(pile[0].exiled_id, card);
            assert_eq!(pile[0].supplier, Some(ExileSupplier::Paired(reader)));
            let sibling = PairedExileSupplier {
                slot: Some(CharacteristicTriggerSlot::CopiedValue {
                    copied_slot: copied_slot + 1,
                }),
                ..reader
            };
            assert!(linked_exile_cards_for_supplier(branch.state(), sibling).is_empty());
        }
    }
}

/// Answer each pending trigger target prompt in order from `targets`, stopping
/// at the first non-prompt state. Returns how many prompts were answered.
fn answer_trigger_targets(runner: &mut GameRunner, targets: &[ObjectId]) -> usize {
    let mut answered = 0;
    while let WaitingFor::TriggerTargetSelection { .. } = runner.state().waiting_for {
        let target = *targets
            .get(answered)
            .expect("a trigger target prompt with no scripted answer");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("trigger target choice");
        answered += 1;
    }
    answered
}

/// Pass priority until the stack is empty, ordering simultaneous triggers as
/// listed and accepting every optional effect. Returns how many optional
/// effects were accepted. Any other prompt fails the test by name.
fn drive_accepting_optionals(runner: &mut GameRunner) -> usize {
    let mut accepted = 0;
    for _ in 0..80 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                accepted += 1;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return accepted,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        runner.act(action).expect("the stack resolves");
    }
    panic!("the stack never emptied");
}

/// CR 603.2d + CR 607.2a + CR 608.2c + CR 608.2h: Panharmonicon doubles the
/// Limousine's enters trigger; each instance chooses its own target. The first
/// resolving instance exiles its target (the pile is read live, so that card is
/// "exiled with" the Vehicle for the second instance); the second exiles its own
/// target and returns the card the FIRST exiled, but not its own ("other").
///
/// Mutants (each must turn this red):
///   - the trigger-bound pile reads only the latch (drop the live leg in
///     `players::pile_entries`): the first instance's card is invisible to the
///     second instance and stays exiled, so both targets end in exile;
///   - the "other" exclusion removed (`exclude_this_way_cards_from_other_linked_pile`
///     not applied): the first instance returns its own target, so after the first
///     resolution the reach guard below fails.
#[test]
fn doubled_mysterious_limousine_returns_the_first_instances_card_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first_target = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let second_target = scenario
        .add_creature(P1, "Runeclaw Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    scenario
        .add_artifact_from_oracle(P0, "Panharmonicon", PANHARMONICON)
        .with_mana_cost(parse_mtgjson_mana_cost("{4}"));
    let limo = scenario
        .add_artifact_to_hand_from_oracle(P0, "Mysterious Limousine", MYSTERIOUS_LIMOUSINE)
        .with_subtypes(vec!["Vehicle"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{W}{W}"))
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = scenario.build();

    runner.cast(limo).commit();
    for _ in 0..10 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().objects[&limo].zone == Zone::Battlefield
        {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(runner.state().objects[&limo].zone, Zone::Battlefield);
    // Two identical enters triggers are ordered first, then each picks its target.
    if let WaitingFor::OrderTriggers { triggers, .. } = runner.state().waiting_for.clone() {
        runner
            .act(GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            })
            .expect("order the doubled triggers");
    }
    // Each instance chooses its own up-to-one target as it is put on the stack.
    assert_eq!(
        answer_trigger_targets(&mut runner, &[first_target, second_target]),
        2,
        "Panharmonicon must put a second enters trigger on the stack"
    );
    assert_eq!(runner.state().stack.len(), 2, "reach: two instances");
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id == limo));

    // The top instance resolves: it exiles its own target, which stays exiled
    // (its "other" excludes the card it just exiled).
    runner.resolve_top();
    let (exiled_first, kept) = match (
        runner.state().objects[&first_target].zone,
        runner.state().objects[&second_target].zone,
    ) {
        (Zone::Exile, Zone::Battlefield) => (first_target, second_target),
        (Zone::Battlefield, Zone::Exile) => (second_target, first_target),
        zones => panic!("exactly one target is exiled by the first instance: {zones:?}"),
    };
    assert_eq!(runner.state().stack.len(), 1, "reach: one instance left");
    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.exiled_id == exiled_first
                && link.source_id == limo
                && matches!(link.kind, ExileLinkKind::UntilSourceLeaves { .. })
        }),
        "reach: the first instance's card is exiled with the Limousine"
    );

    // The second instance exiles its own target and returns the first card.
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    let state = runner.state();
    assert_eq!(
        state.objects[&kept].zone,
        Zone::Exile,
        "CR 608.2c: the card this instance just exiled is not returned"
    );
    assert_eq!(
        state.objects[&exiled_first].zone,
        Zone::Battlefield,
        "CR 608.2h + CR 603.2d: the card the first instance exiled is exiled with \
         the Limousine when the second instance applies its effect, so it returns"
    );
    assert_eq!(state.objects[&exiled_first].controller, P1);
}

/// Mimic Vat on P0's battlefield, two P1 creatures, and P0 holding Wrath of God
/// with four white lands to cast it.
struct VatBoard {
    runner: GameRunner,
    vat: ObjectId,
    victims: [ObjectId; 2],
}

fn vat_board_with_wrath() -> (VatBoard, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vat = scenario
        .add_artifact_from_oracle(P0, "Mimic Vat", MIMIC_VAT)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
        .id();
    let victims = [
        scenario
            .add_creature(P1, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id(),
        scenario
            .add_creature(P1, "Runeclaw Bear", 2, 2)
            .with_subtypes(vec!["Bear"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id(),
    ];
    let wrath = scenario
        .add_spell_to_hand_from_oracle(P0, "Wrath of God", false, WRATH_OF_GOD)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}{W}"))
        .id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    (
        VatBoard {
            runner: scenario.build(),
            vat,
            victims,
        },
        wrath,
    )
}

/// CR 603.2c + CR 608.2h + CR 607.2a: two nontoken creatures die at once, so
/// Mimic Vat's imprint triggers twice. The ruling: "You'll wind up with at most
/// one of those cards exiled, and the rest will be in the appropriate
/// graveyard." The second instance reads the pile live (it holds the first
/// instance's card) and excludes the card it just exiled ("other").
///
/// Mutants: latch-only pile (drop the live leg in `players::pile_entries`) leaves
/// BOTH cards exiled; removing the `Not { LastZoneChanged }` leg of "other"
/// returns each instance's own card, so NEITHER stays exiled.
#[test]
fn mimic_vat_simultaneous_deaths_leave_exactly_one_card_exiled() {
    let (mut board, wrath) = vat_board_with_wrath();
    assert_eq!(
        board.runner.state().objects[&board.vat].zone,
        Zone::Battlefield,
        "reach: Mimic Vat is on the battlefield"
    );
    board.runner.cast(wrath).commit();
    let accepted = drive_accepting_optionals(&mut board.runner);
    assert_eq!(
        accepted, 2,
        "reach: both imprint triggers offered their exile"
    );

    let zones = board
        .victims
        .map(|card| board.runner.state().objects[&card].zone);
    let exiled = zones.iter().filter(|zone| **zone == Zone::Exile).count();
    let in_graveyard = zones
        .iter()
        .filter(|zone| **zone == Zone::Graveyard)
        .count();
    assert_eq!(
        (exiled, in_graveyard),
        (1, 1),
        "exactly one imprinted card stays exiled, the other is in its owner's graveyard: {zones:?}"
    );
    for card in board.victims {
        assert_eq!(board.runner.state().objects[&card].owner, P1);
    }
}

/// CR 400.7 + CR 607.2a + CR 608.2h (Bishop of Binding): the attack trigger of
/// the FIRST incarnation is on the stack; Bishop is blinked with Cloudshift (its
/// first exiled card returns as Bishop leaves), the new incarnation's enters
/// trigger exiles another creature under ITS link, and that link resolves BEFORE
/// the old trigger. The old trigger's X is "the power of the exiled card" read by
/// the old incarnation, which exiled nothing that is still exiled: X is 0 (CR 400.7,
/// CR 607.2a, CR 608.2h). The successor's link must not be read by the old
/// incarnation's trigger.
///
/// Positive control (reads X from the pile at all):
/// `bishop_of_binding_where_x_exiled_card_power::bishop_of_binding_pumps_target_vampire_by_exiled_card_power`
/// (6/6 with a 4/4 exiled; A is read through the latch there). That the live leg
/// admits a link of the live bound incarnation is controlled by
/// `doubled_mysterious_limousine_returns_the_first_instances_card_only` and the
/// unit tests in `players.rs`, not by this row.
///
/// Mutant: remove BOTH stale-reader guards of the live leg in
/// `players::pile_entries` (the `source.identity.is_current(state)` gate and the
/// `snap.supplier == reader` filter). The incarnation gate alone is redundant with
/// the pair filter on this board (the successor's link was made by the successor's
/// ability, so its pair names the new incarnation); the per-kind unit test
/// `a_stale_reader_never_reads_a_successor_incarnations_link_of_any_kind` fixes
/// the pair so that only the incarnation gate refuses, and fails on its removal.
/// With both removed the old trigger reads B (power 3) and the Vampire is 5/5.
#[test]
fn bishop_of_binding_old_attack_trigger_does_not_read_the_successors_exiled_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bishop = scenario
        .add_creature_to_hand_from_oracle(P0, "Bishop of Binding", 1, 1, BISHOP_OF_BINDING)
        .with_subtypes(vec!["Vampire", "Cleric"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{W}"))
        .id();
    // The pump recipient: a second Vampire P0 controls (the trigger's target).
    let vampire = scenario
        .add_creature(P0, "Vampire Ally", 2, 2)
        .with_subtypes(vec!["Vampire"])
        .id();
    // A is exiled by the first incarnation's enters trigger; B by the second's.
    let card_a = scenario.add_creature(P1, "Exiled Brute", 4, 4).id();
    let card_b = scenario.add_creature(P1, "Second Brute", 3, 3).id();
    scenario.add_creature(P1, "Idle Bystander", 1, 1);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let mut runner = scenario.build();

    // Incarnation 1: its enters trigger exiles A under an `UntilSourceLeaves` link.
    runner.cast(bishop).target_object(card_a).resolve();
    assert_eq!(runner.state().objects[&card_a].zone, Zone::Exile);
    runner
        .state_mut()
        .objects
        .get_mut(&bishop)
        .unwrap()
        .summoning_sick = false;

    // Attack: the attack trigger (bound to this incarnation) targets the Vampire.
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bishop, AttackTarget::Player(P1))])
        .expect("declare Bishop as an attacker");
    answer_trigger_targets(&mut runner, &[vampire]);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the attack trigger waits"
    );
    let attack_incarnation = {
        let entry = runner.state().stack.back().expect("the attack trigger");
        assert_eq!(entry.source_id, bishop);
        entry
            .ability()
            .and_then(|ability| ability.trigger_source.as_ref())
            .expect("a placed trigger carries its source context")
            .identity
            .reference
            .incarnation
    };

    // In response: Cloudshift on Bishop. A returns as Bishop leaves; Bishop
    // returns as a new incarnation whose enters trigger exiles B.
    runner.cast(cloudshift).target_object(bishop).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&card_a].zone,
        Zone::Battlefield,
        "reach: A returned when the first incarnation left"
    );
    assert_eq!(
        answer_trigger_targets(&mut runner, &[card_b]),
        1,
        "reach: the new incarnation's enters trigger asked for its target"
    );
    runner.resolve_top();

    // Reach guard, before the old trigger resolves.
    {
        let state = runner.state();
        assert_eq!(state.stack.len(), 1, "only the old attack trigger is left");
        let entry = state.stack.back().unwrap();
        assert_eq!(entry.source_id, bishop);
        let ability = entry.ability().expect("the old attack trigger");
        let bound = ability
            .trigger_source
            .as_ref()
            .unwrap()
            .identity
            .reference
            .incarnation;
        assert_eq!(
            bound, attack_incarnation,
            "still the attack-time incarnation"
        );
        assert_ne!(
            state.objects[&bishop].incarnation, bound,
            "Bishop is a new incarnation: the old trigger is a stale reader"
        );
        assert!(
            ability.targets.contains(&TargetRef::Object(vampire)),
            "the old trigger still targets the Vampire: {:?}",
            ability.targets
        );
        assert_eq!(state.objects[&card_b].zone, Zone::Exile);
        assert!(
            state.exile_links.iter().any(|link| link.exiled_id == card_b
                && link.source_id == bishop
                && matches!(link.kind, ExileLinkKind::UntilSourceLeaves { .. })),
            "B is exiled with Bishop (the new incarnation): {:?}",
            state.exile_links
        );
    }

    // The old trigger resolves.
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("empty blocks");
            }
            other => panic!("unexpected prompt resolving the old trigger: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "reach: the old trigger resolved"
    );
    let pumped = &runner.state().objects[&vampire];
    assert_eq!(
        (
            pumped.power(Reader::Outside),
            pumped.toughness(Reader::Outside)
        ),
        (Some(2), Some(2)),
        "CR 400.7 + CR 608.2h: the old incarnation exiled no card that is still \
         exiled, so X is 0; a 5/5 means it read the successor's exiled card"
    );
    assert_eq!(runner.state().objects[&card_b].zone, Zone::Exile);
}

fn vat_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    scenario.with_library_top(P1, &["Forest"]);
    // Pay the printed helper spell costs in this main phase.
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Black,
            ManaType::Green,
            ManaType::Blue,
            ManaType::White,
        ]
        .into_iter()
        .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
        .collect(),
    );
    scenario
}

fn add_vat(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Mimic Vat", MIMIC_VAT)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
        .id()
}

fn murder(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}{B}"))
        .id()
}

fn sprout(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Sprout",
            true,
            "Create a 1/1 green Saproling creature token.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id()
}

#[track_caller]
fn assert_priority_at_depth(runner: &GameRunner, depth: usize) {
    assert_eq!(runner.state().stack.len(), depth);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

/// Stop above any activation already on the stack. Each Vat independently
/// offers the imprint; accept only the specified source's trigger.
fn kill_and_imprint(runner: &mut GameRunner, spell: ObjectId, victim: ObjectId, vat: ObjectId) {
    let depth = runner.state().stack.len();
    runner.cast(spell).target_object(victim).commit();
    let mut accepted = 0;
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.len() == depth => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(*player, P0);
                let accept = *source_id == vat;
                accepted += usize::from(accept);
                GameAction::DecideOptionalEffect { accept }
            }
            other => panic!("unexpected Murder or imprint prompt: {other:?}"),
        };
        runner.act(action).unwrap();
    }
    assert_priority_at_depth(runner, depth);
    assert_eq!(accepted, 1);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert!(runner
        .state()
        .exile_links
        .iter()
        .any(|link| link.source_id == vat && link.exiled_id == victim && link.supplier.is_some()));
}

fn activate_vat(runner: &mut GameRunner, vat: ObjectId) {
    let depth = runner.state().stack.len();
    for _ in 0..3 {
        let _ = runner.state_mut().add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        );
    }
    let available = runner.state().players[0].mana_pool.total();
    assert!(!runner.state().objects[&vat].tapped);
    runner
        .act(GameAction::ActivateAbility {
            source_id: vat,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert_priority_at_depth(runner, depth + 1);
    let entry = runner.state().stack.back().unwrap();
    assert_eq!(entry.source_id, vat);
    assert!(entry.ability().unwrap().targets.is_empty());
    assert!(runner.state().objects[&vat].tapped);
    assert_eq!(runner.state().players[0].mana_pool.total(), available - 3);
}

fn choose_imprint(
    runner: &mut GameRunner,
    vat: ObjectId,
    expected: &[ObjectId],
    selected: ObjectId,
) {
    let depth = runner.state().stack.len() - 1;
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player,
        source_id,
        cards,
        count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Vat's resolution choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*player, *source_id, *count, *up_to), (P0, vat, 1, false));
    assert_eq!(cards.len(), expected.len());
    assert!(expected.iter().all(|id| cards.contains(id)), "{cards:?}");
    assert_eq!(
        cards.last(),
        Some(&selected),
        "choose the last offered card"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![selected],
        })
        .unwrap();
    assert_priority_at_depth(runner, depth);
}

fn battlefield_tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect()
}

fn ordinary_token(runner: &mut GameRunner, spell: ObjectId) -> ObjectId {
    let before = battlefield_tokens(runner);
    runner.cast(spell).resolve();
    assert_priority_at_depth(runner, 0);
    let &[token] = runner.state().last_created_token_ids.as_slice() else {
        panic!("Sprout must create exactly one Saproling");
    };
    assert!(!before.contains(&token));
    assert_eq!(battlefield_tokens(runner).len(), before.len() + 1);
    assert_ordinary_survives(runner, token);
    token
}

#[track_caller]
fn assert_ordinary_survives(runner: &GameRunner, token: ObjectId) {
    assert!(
        runner.state().battlefield.contains(&token),
        "Sprout's Saproling {token:?} must stay on the battlefield"
    );
    let object = &runner.state().objects[&token];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(!object.keywords.contains(&Keyword::Haste));
}

fn assert_new_copy(runner: &GameRunner, donor_id: ObjectId) -> ObjectId {
    let &[id] = runner.state().last_created_token_ids.as_slice() else {
        panic!("expected exactly one fresh copy");
    };
    let donor = &runner.state().objects[&donor_id];
    let copy = &runner.state().objects[&id];
    assert_eq!(donor.zone, Zone::Exile);
    assert!(copy.is_token);
    assert_eq!((copy.zone, copy.controller), (Zone::Battlefield, P0));
    assert_eq!(copy.name, donor.name);
    assert_eq!(copy.mana_cost, donor.mana_cost);
    assert_eq!(copy.card_types, donor.card_types);
    assert_eq!(
        (copy.power(Reader::Outside), copy.toughness(Reader::Outside)),
        (
            donor.power(Reader::Outside),
            donor.toughness(Reader::Outside)
        )
    );
    assert!(copy.keywords.contains(&Keyword::Haste));
    id
}

#[test]
fn mimic_vats_read_live_imprints_and_exile_each_copy_at_its_own_next_end_step() {
    let mut scenario = vat_scenario();
    let first = add_vat(&mut scenario);
    let second = add_vat(&mut scenario);
    let bear = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let elf = scenario
        .add_creature_from_oracle(P1, "Llanowar Elves", 1, 1, "{T}: Add {G}.")
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let drake = scenario
        .add_creature(P1, "Wind Drake", 2, 2)
        .with_keyword(Keyword::Flying)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .id();
    let kills = [
        murder(&mut scenario),
        murder(&mut scenario),
        murder(&mut scenario),
    ];
    let saproling_spell = sprout(&mut scenario);
    let disenchant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Disenchant",
            true,
            "Destroy target artifact or enchantment.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    let mut runner = scenario.build();
    let ordinary = ordinary_token(&mut runner, saproling_spell);
    kill_and_imprint(&mut runner, kills[0], bear, first);
    kill_and_imprint(&mut runner, kills[1], elf, second);
    activate_vat(&mut runner, first);
    kill_and_imprint(&mut runner, kills[2], drake, first);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    choose_imprint(&mut runner, first, &[drake], drake);
    let first_copy = assert_new_copy(&runner, drake);
    assert!(runner.state().objects[&first_copy]
        .keywords
        .contains(&Keyword::Flying));
    assert_eq!(battlefield_tokens(&runner).len(), 2);
    runner.cast(disenchant).target_object(first).resolve();
    assert_eq!(runner.state().objects[&first].zone, Zone::Graveyard);
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    assert_priority_at_depth(&runner, 1);
    activate_vat(&mut runner, second);
    choose_imprint(&mut runner, second, &[elf], elf);
    let second_copy = assert_new_copy(&runner, elf);
    assert!(!runner.state().objects[&elf].abilities.is_empty());
    assert_eq!(
        runner.state().objects[&second_copy].abilities,
        runner.state().objects[&elf].abilities
    );
    assert_eq!(battlefield_tokens(&runner).len(), 3);
    runner.resolve_top();
    assert_priority_at_depth(&runner, 0);
    assert!(!runner.state().battlefield.contains(&first_copy));
    assert!(runner.state().battlefield.contains(&second_copy));
    assert_ordinary_survives(&runner, ordinary);
    // Already in the end step with priority. Pass out of that window
    // without invoking the phase-entry driver on the same step again.
    runner.pass_both_players();
    assert_ne!(runner.state().phase, Phase::End);
    assert!(runner.state().battlefield.contains(&second_copy));
    runner.advance_to_end_step();
    assert_eq!(
        (runner.state().phase, runner.state().active_player),
        (Phase::End, P1)
    );
    assert_priority_at_depth(&runner, 1);
    runner.resolve_top();
    assert_priority_at_depth(&runner, 0);
    assert_eq!(battlefield_tokens(&runner), vec![ordinary]);
    assert_ordinary_survives(&runner, ordinary);
}

#[test]
fn mimic_vat_chooses_one_of_two_linked_components_and_excludes_the_other_vats_card() {
    let mut scenario = vat_scenario();
    let vat = add_vat(&mut scenario);
    let other = add_vat(&mut scenario);
    let a = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let b = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let exile = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Swords to Plowshares",
            true,
            "Exile target creature. Its controller gains life equal to its power.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let foreign = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let kills = [murder(&mut scenario), murder(&mut scenario)];
    let mut runner = scenario.build();
    kill_and_imprint(&mut runner, kills[0], a, vat);
    kill_and_imprint(&mut runner, kills[1], foreign, other);
    runner.cast(exile).target_object(b).resolve();
    assert_eq!(runner.state().objects[&b].zone, Zone::Exile);
    // Consumer fixture for a melded death: both components were exiled by
    // exactly the same ability. Ordinary, separate deaths replace an imprint.
    let mut second_link = runner
        .state()
        .exile_links
        .iter()
        .find(|link| link.exiled_id == a)
        .unwrap()
        .clone();
    second_link.exiled_id = b;
    runner.state_mut().exile_links.push(second_link);
    activate_vat(&mut runner, vat);
    choose_imprint(&mut runner, vat, &[a, b], b);
    let copy = assert_new_copy(&runner, b);
    assert_eq!(battlefield_tokens(&runner), vec![copy]);
    for id in [a, b, foreign] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
}

#[test]
fn empty_mimic_vat_leaves_prior_and_later_saprolings_alone() {
    let mut scenario = vat_scenario();
    let vat = add_vat(&mut scenario);
    let spell = sprout(&mut scenario);
    let later_spell = sprout(&mut scenario);
    let mut runner = scenario.build();
    let ordinary = ordinary_token(&mut runner, spell);
    activate_vat(&mut runner, vat);
    runner.resolve_top();
    assert_priority_at_depth(&runner, 0);
    assert_eq!(battlefield_tokens(&runner), vec![ordinary]);
    assert_ordinary_survives(&runner, ordinary);
    let later = ordinary_token(&mut runner, later_spell);
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    drive_accepting_optionals(&mut runner);
    assert_ordinary_survives(&runner, ordinary);
    assert_ordinary_survives(&runner, later);
    assert_eq!(battlefield_tokens(&runner).len(), 2);
}

#[test]
fn mimic_vat_can_choose_a_manifested_instant_but_only_copies_the_permanent_card() {
    for manifest_instant in [true, false] {
        let mut scenario = vat_scenario();
        let vat = add_vat(&mut scenario);
        let donor = if manifest_instant {
            scenario
                .add_spell_to_library_top(P0, "Lightning Bolt", true)
                .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
                .id()
        } else {
            scenario.add_land_to_library_top(P0, "Forest").id()
        };
        let manifest = scenario.add_spell_to_hand_from_oracle(P0, "Soul Summons", false, "Manifest the top card of your library. (Put it onto the battlefield face down as a 2/2 creature. Turn it face up any time for its mana cost if it's a creature card.)").with_mana_cost(parse_mtgjson_mana_cost("{1}{W}")).id();
        let kill = murder(&mut scenario);
        let saproling = sprout(&mut scenario);
        let later_spell = sprout(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(manifest).resolve();
        assert!(runner.state().objects[&donor].face_down);
        assert_eq!(runner.state().objects[&donor].zone, Zone::Battlefield);
        kill_and_imprint(&mut runner, kill, donor, vat);
        let ordinary = ordinary_token(&mut runner, saproling);
        activate_vat(&mut runner, vat);
        choose_imprint(&mut runner, vat, &[donor], donor);
        if manifest_instant {
            assert_eq!(battlefield_tokens(&runner), vec![ordinary]);
        } else {
            let copy = assert_new_copy(&runner, donor);
            assert!(runner.state().battlefield.contains(&copy));
            assert_eq!(battlefield_tokens(&runner).len(), 2);
        }
        assert_ordinary_survives(&runner, ordinary);
        let later = ordinary_token(&mut runner, later_spell);
        runner.advance_to_end_step();
        assert_eq!(runner.state().phase, Phase::End);
        drive_accepting_optionals(&mut runner);
        assert_ordinary_survives(&runner, ordinary);
        assert_ordinary_survives(&runner, later);
        assert_eq!(battlefield_tokens(&runner).len(), 2);
    }
}

#[test]
fn departed_mimic_vat_activation_chooses_its_own_still_exiled_imprint_after_blink() {
    let mut scenario = vat_scenario();
    let vat = add_vat(&mut scenario);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let original = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let successor = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let kills = [murder(&mut scenario), murder(&mut scenario)];
    let blink = scenario.add_spell_to_hand_from_oracle(P0, "Ghostly Flicker", true, "Exile two target artifacts, creatures, and/or lands you control, then return those cards to the battlefield under your control.").with_mana_cost(parse_mtgjson_mana_cost("{2}{U}")).id();
    let mut runner = scenario.build();
    kill_and_imprint(&mut runner, kills[0], original, vat);
    let old_incarnation = runner.state().objects[&vat].incarnation;
    activate_vat(&mut runner, vat);
    runner.cast(blink).target_objects(&[vat, island]).commit();
    runner.resolve_top();
    assert_priority_at_depth(&runner, 1);
    assert_eq!(runner.state().objects[&vat].zone, Zone::Battlefield);
    assert_ne!(runner.state().objects[&vat].incarnation, old_incarnation);
    kill_and_imprint(&mut runner, kills[1], successor, vat);
    assert_eq!(runner.state().objects[&original].zone, Zone::Exile);
    choose_imprint(&mut runner, vat, &[original], original);
    let copy = assert_new_copy(&runner, original);
    assert_eq!(battlefield_tokens(&runner), vec![copy]);
    assert_eq!(runner.state().objects[&successor].zone, Zone::Exile);
}
