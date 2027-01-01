//! Bare choose instructions resolve without targeting; explicit targets do not.

use engine::game::object_reads::Reader;
use std::collections::HashSet;

use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{DelayedTriggerCondition, Effect, TargetChoiceTiming, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use super::rules::run_combat;
use crate::support::shared_card_db as load_db;

const FINAL_SHOWDOWN: &str = "Spree (Choose one or more additional costs.)\n+ {1} — All creatures lose all abilities until end of turn.\n+ {1} — Choose a creature you control. It gains indestructible until end of turn.\n+ {3}{W}{W} — Destroy all creatures.";

#[test]
fn final_showdown_chooses_shroud_creature_only_at_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shroud = scenario
        .add_creature(P0, "Shroud creature", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let hexproof = scenario
        .add_creature(P0, "Hexproof creature", 2, 2)
        .with_keyword(Keyword::Hexproof)
        .id();
    let opposing = scenario.add_creature(P1, "Opposing creature", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Final Showdown", true, FINAL_SHOWDOWN)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .unwrap();
    // CR 115.10 + CR 115.10a: the mode has no cast-time target.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, spell);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);

    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "must reach the creature choice"
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
    // CR 608.2d: only now is a creature chosen, without target restrictions.
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected resolution creature choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, spell);
    assert_eq!(*count, 1);
    assert!(!*up_to);
    assert!(cards.contains(&shroud));
    assert!(cards.contains(&hexproof));
    assert!(!cards.contains(&opposing));
    runner
        .act(GameAction::SelectCards {
            cards: vec![shroud],
        })
        .unwrap();
    assert!(runner.state().objects[&shroud].has_keyword(&Keyword::Indestructible));
    assert!(!runner.state().objects[&hexproof].has_keyword(&Keyword::Indestructible));
    assert!(!runner.state().objects[&opposing].has_keyword(&Keyword::Indestructible));
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

#[test]
fn explicit_target_spell_prompts_at_cast_and_excludes_shroud() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shroud = scenario
        .add_creature(P0, "Shroud creature", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let hexproof = scenario
        .add_creature(P0, "Hexproof creature", 2, 2)
        .with_keyword(Keyword::Hexproof)
        .id();
    let plain = scenario.add_creature(P0, "Plain creature", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::Green);
    // Giant Growth is the printed explicit-target control; Final Showdown has no such mode.
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // CR 601.2c: a printed target is announced as part of casting.
    let WaitingFor::TargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected cast-time target selection: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(hexproof)));
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(plain)));
    assert!(!selection
        .current_legal_targets
        .contains(&TargetRef::Object(shroud)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(hexproof)),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&hexproof].power(Reader::Outside),
        Some(5)
    );
    assert_eq!(
        runner.state().objects[&shroud].power(Reader::Outside),
        Some(2)
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// Synthetic Oracle: no printed card pairs a bare choose in a later chunk with a
/// distinct later printed target through this path. The nearest printed card is
/// Crush Underfoot ("Choose a Giant creature you control. It deals damage equal
/// to its power to target creature."), whose choice opens the spell.
/// Pins two facts (CR 115.10a + CR 608.2d): a bare choose in a LATER chunk
/// resolves at resolution time, with no cast-time prompt of its own, and the later
/// printed target (CR 601.2c) is still the only cast-time prompt. At resolution
/// the controller picks among their own creatures only, and the damage uses the
/// picked creature's power.
#[test]
fn later_chunk_bare_choose_resolves_at_resolution_and_later_printed_target_is_announced() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The spell's Draw must not empty the library and lose the game.
    scenario.with_library_top(P0, &["Library card"]);
    // Different powers, so the damage tells which creature was bound.
    let own = scenario.add_creature(P0, "Own creature", 2, 2).id();
    let other_own = scenario.add_creature(P0, "Other own creature", 4, 4).id();
    let opposing = scenario.add_creature(P1, "Opposing creature", 3, 3).id();
    let other_opposing = scenario
        .add_creature(P1, "Other opposing creature", 3, 3)
        .id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Mid-chain choice",
            true,
            "Draw a card. Choose a creature you control. It deals damage equal to its power to target creature you don't control.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // CR 601.2c: the first and only cast-time prompt is the printed target slot;
    // the bare choose in the later chunk has no slot of its own.
    let WaitingFor::TargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the printed target while casting: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(
        selection
            .current_legal_targets
            .contains(&TargetRef::Object(opposing)),
        "the printed opponent-creature target must actually be offered"
    );
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(other_opposing)));
    assert!(
        !selection
            .current_legal_targets
            .contains(&TargetRef::Object(own)),
        "the bare choose must not replace the printed target slot"
    );
    assert!(!selection
        .current_legal_targets
        .contains(&TargetRef::Object(other_own)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(opposing)),
        })
        .unwrap();
    // No further cast-time prompt: the spell is on the stack.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, spell);
    let root = entry
        .ability()
        .expect("the cast spell must carry its ability");
    let choice = std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
        .find(|node| matches!(node.effect, Effect::TargetOnly { .. }))
        .expect("the cast spell must retain its bare-choice instruction");
    assert_eq!(choice.target_choice_timing, TargetChoiceTiming::Resolution);
    assert!(choice.targets.is_empty());
    let damage = std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
        .find(|node| matches!(node.effect, Effect::DealDamage { .. }))
        .expect("the cast spell must retain its printed damage instruction");
    assert_eq!(damage.target_choice_timing, TargetChoiceTiming::Stack);
    assert!(
        damage.targets.contains(&TargetRef::Object(opposing)),
        "the damage target must already be announced on the stack: {damage:#?}"
    );
    assert!(!damage.targets.contains(&TargetRef::Object(other_opposing)));

    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "must reach the creature choice"
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
    // CR 608.2d: only now does the controller choose, among their own creatures.
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the untargeted creature choice during resolution: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, spell);
    assert_eq!(*count, 1);
    assert!(!*up_to);
    assert!(cards.contains(&own));
    assert!(cards.contains(&other_own));
    assert!(!cards.contains(&opposing));
    assert!(!cards.contains(&other_opposing));
    assert_eq!(
        runner.state().objects[&opposing].damage_marked(Reader::Outside),
        0
    );
    runner
        .act(GameAction::SelectCards { cards: vec![own] })
        .unwrap();
    assert_eq!(
        runner.state().objects[&opposing].damage_marked(Reader::Outside),
        2,
        "the damage must use the picked 2-power creature, not the 4-power one"
    );
    assert_eq!(
        runner.state().objects[&other_opposing].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&own].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&other_own].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Sakashima the Impostor Avatar is a Vanguard: it stays in the command zone and
/// is not a permanent (CR 313.2). The engine has no command-zone vanguard host, so
/// this test puts the printed activated ability on a synthetic 1/1 creature body
/// that carries the card's name; only the ability text is the card's.
#[test]
fn sakashima_avatar_announces_copy_source_then_prompts_recipient_at_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let avatar = scenario
        .add_creature_from_oracle(
            P0,
            "Sakashima the Impostor Avatar",
            1,
            1,
            "{2}: Choose a creature you control. It becomes a copy of target creature except for its name.",
        )
        .id();
    let shroud = scenario
        .add_creature(P0, "Shroud recipient", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let copy_source = scenario.add_creature(P0, "Copy source", 5, 7).id();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let mut runner = scenario.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: avatar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::TargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected copy-source target during activation: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(copy_source)));
    assert!(!selection
        .current_legal_targets
        .contains(&TargetRef::Object(shroud)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(copy_source)),
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, avatar);
    let head = entry
        .ability()
        .expect("the activated ability must be on the stack");
    assert!(
        head.targets.is_empty(),
        "the resolution-time recipient must have no activation-time target slot"
    );
    let copy = head
        .sub_ability
        .as_deref()
        .expect("the copy-source instruction must remain on the stack");
    assert_eq!(copy.targets, vec![TargetRef::Object(copy_source)]);

    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "must reach the copy-recipient choice"
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected untargeted copy-recipient choice during resolution: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, avatar);
    assert_eq!(*count, 1);
    assert!(!*up_to);
    assert!(cards.contains(&shroud));
    assert!(cards.contains(&copy_source));
    runner
        .act(GameAction::SelectCards {
            cards: vec![shroud],
        })
        .unwrap();
    // This test covers choice timing only, not the BecomeCopy result. The
    // recipient does not become the copy; the same holds on upstream main with a
    // Stack-timed recipient (#10687).
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Synthetic Oracle: no printed card pairs a bare-choice mode with a later targeted
/// mode through this path; nearest analogue is Final Showdown's spree modes.
#[test]
fn modal_bare_choose_mode_does_not_hide_later_mode_target() {
    const ORACLE: &str = "Spree (Choose one or more additional costs.)\n+ {1} — Draw a card.\n+ {1} — Choose a creature you control. It gains indestructible until end of turn.\n+ {1} — Deal 2 damage to target creature you don't control.";

    // [1, 2] keeps the bare choose at the combined root. Selecting mode 0 as
    // well makes it a sub-ability, exercising the mid-chain deferral predicate.
    for indices in [&[1, 2][..], &[0, 1, 2][..]] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P0, &["Modal draw card"]);
        let own = scenario.add_creature(P0, "Own creature", 2, 2).id();
        let other_own = scenario.add_creature(P0, "Other own creature", 2, 2).id();
        let opposing = scenario.add_creature(P1, "Opposing creature", 3, 3).id();
        let other_opposing = scenario
            .add_creature(P1, "Other opposing creature", 3, 3)
            .id();
        for _ in 0..4 {
            scenario.add_basic_land(P0, ManaColor::White);
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Modal choice timing probe", true, ORACLE)
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mut runner = scenario.build();
        let choice_mode = &runner.state().objects[&spell].abilities[1];
        assert!(
            matches!(choice_mode.effect.as_ref(), Effect::TargetOnly { .. }),
            "mode 1 must reach the bare-choice producer: {choice_mode:#?}"
        );
        assert_eq!(
            choice_mode.target_choice_timing,
            TargetChoiceTiming::Resolution
        );
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ModeChoice { player: P0, .. }
        ));
        runner
            .act(GameAction::SelectModes {
                indices: indices.to_vec(),
            })
            .unwrap();
        let WaitingFor::TargetSelection {
            player, selection, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "{indices:?}: the later mode must announce its target while casting: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert!(
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(opposing)),
            "{indices:?}: the later mode's opponent-creature target must be offered"
        );
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(other_opposing)));
        assert!(!selection
            .current_legal_targets
            .contains(&TargetRef::Object(own)));
        assert!(!selection
            .current_legal_targets
            .contains(&TargetRef::Object(other_own)));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(opposing)),
            })
            .unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().stack.len(), 1);
        let entry = &runner.state().stack[0];
        assert_eq!(entry.source_id, spell);
        let root = entry
            .ability()
            .expect("the modal spell must carry its selected instructions");
        let damage = std::iter::successors(Some(root), |node| node.sub_ability.as_deref())
            .find(|node| matches!(node.effect, Effect::DealDamage { .. }))
            .expect("the selected damage mode must be on the stack");
        assert_eq!(
            damage.targets,
            vec![TargetRef::Object(opposing)],
            "{indices:?}: the damage target must already be announced"
        );

        for _ in 0..8 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            assert!(
                !runner.state().stack.is_empty(),
                "{indices:?}: must reach the bare-choice mode"
            );
            runner.act(GameAction::PassPriority).unwrap();
        }
        let WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            count,
            up_to,
            source_id,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "{indices:?}: the bare-choice mode must still prompt at resolution: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert_eq!(*source_id, spell);
        assert_eq!(*count, 1);
        assert!(!*up_to);
        assert!(cards.contains(&own));
        assert!(cards.contains(&other_own));
        assert!(!cards.contains(&opposing));
        assert!(!cards.contains(&other_opposing));
        assert_eq!(
            runner.state().objects[&opposing].damage_marked(Reader::Outside),
            0,
            "{indices:?}: the later damage mode must wait for the choice"
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![other_own],
            })
            .unwrap();
        assert!(runner.state().objects[&other_own].has_keyword(&Keyword::Indestructible));
        assert!(!runner.state().objects[&own].has_keyword(&Keyword::Indestructible));
        assert_eq!(
            runner.state().objects[&opposing].damage_marked(Reader::Outside),
            2
        );
        assert_eq!(
            runner.state().objects[&other_opposing].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

/// Synthetic Oracle: no printed card covers this distinct later-target path;
/// nearest analogue is Crush Underfoot, whose target is mis-lowered on main.
#[test]
fn head_bare_choose_does_not_hide_later_printed_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let plain = scenario.add_creature(P0, "Plain creature", 2, 8).id();
    let shroud = scenario
        .add_creature(P0, "Shroud creature", 5, 8)
        .with_keyword(Keyword::Shroud)
        .id();
    let target = scenario.add_creature(P1, "Opposing target", 1, 12).id();
    let other_opposing = scenario.add_creature(P1, "Other target", 3, 12).id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Head choice",
            true,
            "Choose a creature you control. It deals damage equal to its power to target creature you don't control.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::TargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the printed opposing-creature target while casting: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(target)));
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Object(other_opposing)));
    assert!(!selection
        .current_legal_targets
        .contains(&TargetRef::Object(plain)));
    assert!(!selection
        .current_legal_targets
        .contains(&TargetRef::Object(shroud)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, spell);
    let head = entry
        .ability()
        .expect("the head-choice spell must be on the stack");
    assert!(matches!(head.effect, Effect::TargetOnly { .. }));
    assert_eq!(head.target_choice_timing, TargetChoiceTiming::Resolution);
    assert!(head.targets.is_empty());
    let damage = head
        .sub_ability
        .as_deref()
        .expect("the printed damage instruction must remain on the stack");
    assert!(matches!(damage.effect, Effect::DealDamage { .. }));
    assert_eq!(damage.target_choice_timing, TargetChoiceTiming::Stack);
    assert_eq!(damage.targets, vec![TargetRef::Object(target)]);

    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "must reach the creature choice"
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the untargeted creature choice during resolution: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, spell);
    assert_eq!(*count, 1);
    assert!(!*up_to);
    assert!(cards.contains(&plain));
    assert!(cards.contains(&shroud));
    assert!(!cards.contains(&target));
    assert!(!cards.contains(&other_opposing));
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        0
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![shroud],
        })
        .unwrap();
    assert_eq!(
        runner.state().objects[&target].damage_marked(Reader::Outside),
        5,
        "the damage must use the picked shroud creature's power, not the plain creature's 2 power"
    );
    assert_eq!(runner.state().objects[&target].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&plain].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&shroud].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&other_opposing].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Casts `text` as a {G} sorcery-speed spell for P0 against a board of one P0
/// creature and `artifacts` P1 artifacts.
fn cast_with_artifacts(
    name: &str,
    text: &str,
    artifacts: usize,
) -> (GameRunner, ObjectId, Vec<ObjectId>, Result<(), String>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature(P0, "Own creature", 2, 2);
    let artifact_ids: Vec<ObjectId> = (0..artifacts)
        .map(|index| {
            scenario
                .add_artifact_from_oracle(P1, &format!("Opposing artifact {index}"), "")
                .id()
        })
        .collect();
    scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|_| ())
        .map_err(|error| format!("{error:?}"));
    (runner, spell, artifact_ids, result)
}

/// CR 601.2c + CR 608.2d: the two producers whose `TargetOnly` choice was already
/// `Resolution`-timed before this change (the object-and-player choice, and a
/// choice under an "any opponent may" scope through the accepting-player
/// fallback) keep that timing. When such a choice sits mid-chain, the engine's
/// `TargetOnly` exemption in `defers_conditional_target_selection` now lets the
/// printed target of an independent later instruction be announced as the spell
/// is cast, where before it was deferred with the choice. A spell with no legal
/// artifact is rejected, and with one the artifact is announced on the destroy
/// instruction while the choice itself stays a resolution-time pick. Synthetic
/// Oracle: Risky Move's "choose a creature you control and an opponent" and an
/// "any opponent may choose" choice, each between "Draw a card." and "Destroy
/// target artifact."; no printed card has a later printed target after either
/// choice (Risky Move's choice opens its trigger and has none).
#[test]
fn earlier_resolution_choices_keep_a_later_printed_target_at_cast() {
    for (name, text) in [
        (
            "Synthetic object-and-player choice",
            "Draw a card. Choose a creature you control and an opponent. Destroy target artifact.",
        ),
        (
            "Synthetic accepting-player choice",
            "Draw a card. Any opponent may choose a creature you control. Destroy target artifact.",
        ),
    ] {
        let (runner, spell, _, result) = cast_with_artifacts(name, text, 0);
        let error = result.expect_err("no artifact: the printed target has no legal choice");
        assert!(
            error.contains("No legal targets available"),
            "{name}: {error}"
        );
        assert_eq!(runner.state().objects[&spell].zone, Zone::Hand, "{name}");

        let (runner, spell, artifacts, result) = cast_with_artifacts(name, text, 1);
        result.unwrap_or_else(|error| panic!("{name}: one artifact makes it castable: {error}"));
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{name}: {:?}",
            runner.state().waiting_for
        );
        let entry = &runner.state().stack[0];
        assert_eq!(entry.source_id, spell, "{name}");
        let head = entry.ability().expect("the spell must be on the stack");
        let chain: Vec<_> =
            std::iter::successors(Some(head), |node| node.sub_ability.as_deref()).collect();
        let choice = chain
            .iter()
            .find(|node| matches!(node.effect, Effect::TargetOnly { .. }))
            .unwrap_or_else(|| panic!("{name}: the mid-chain choice"));
        assert_eq!(
            choice.target_choice_timing,
            TargetChoiceTiming::Resolution,
            "{name}: the choice keeps its resolution timing"
        );
        assert!(
            choice.targets.is_empty(),
            "{name}: the choice is not announced"
        );
        let destroy = chain
            .iter()
            .find(|node| matches!(node.effect, Effect::Destroy { .. }))
            .unwrap_or_else(|| panic!("{name}: the destroy instruction must remain on the stack"));
        assert_eq!(
            destroy.targets,
            vec![TargetRef::Object(artifacts[0])],
            "{name}: the artifact is announced while casting"
        );
    }
}

// ---------------------------------------------------------------------------
// Printed cards whose bare, untargeted "choose a <object> you control" sits in
// a LATER chunk of the chain (CR 115.10a + CR 608.2d): the choice is made while
// the effect resolves, never while the spell or ability is put on the stack.
// ---------------------------------------------------------------------------

/// Pass priority until the next non-priority prompt. Every pass is made with a
/// non-empty stack, so a resolution that finishes without prompting fails here
/// instead of being papered over by a further pass.
fn pass_priority_to_prompt(runner: &mut GameRunner, what: &str) {
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "{what}: the stack emptied before the expected prompt appeared: {:?}",
            runner.state().waiting_for
        );
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{what}: no prompt appeared within 8 priority passes"
    );
}

/// The resolution finished: nothing left on the stack and no pending prompt.
/// An empty stack alone can coexist with a suspended resolution.
fn assert_resolution_settled(runner: &GameRunner, what: &str) {
    assert!(
        runner.state().stack.is_empty(),
        "{what}: the stack must be empty"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{what}: expected priority with no pending prompt, got {:?}",
        runner.state().waiting_for
    );
}

fn id_set(ids: &[ObjectId]) -> HashSet<ObjectId> {
    ids.iter().copied().collect()
}

fn loyalty(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Loyalty)
        .copied()
        .unwrap_or(0)
}

const THE_ELDERSPELL: &str = "Destroy any number of target planeswalkers. Choose a planeswalker you control. Put two loyalty counters on it for each planeswalker destroyed this way.";
const WALKER_ABILITY: &str = "+1: You gain 1 life.";

/// The Elderspell: the printed "any number of target planeswalkers" is announced
/// while casting (CR 601.2c); the later bare "Choose a planeswalker you control"
/// is made while the spell resolves (CR 115.10a + CR 608.2d) and offers only the
/// controller's own planeswalkers. The counters follow the number destroyed this
/// way (CR 701.8a), and loyalty is the number of loyalty counters (CR 306.5c).
#[test]
fn elderspell_counts_destroyed_planeswalkers_and_offers_only_own_planeswalkers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Different starting loyalties, so the counters tell which walker was bound.
    let own_low = scenario
        .add_planeswalker_from_oracle(P0, "Own Low Walker", "Jace", 5, WALKER_ABILITY)
        .id();
    let own_high = scenario
        .add_planeswalker_from_oracle(P0, "Own High Walker", "Chandra", 6, WALKER_ABILITY)
        .id();
    let victim = scenario
        .add_planeswalker_from_oracle(P1, "Opposing Victim Walker", "Liliana", 4, WALKER_ABILITY)
        .id();
    let spared = scenario
        .add_planeswalker_from_oracle(P1, "Opposing Spared Walker", "Nissa", 7, WALKER_ABILITY)
        .id();
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "The Elderspell", false, THE_ELDERSPELL)
        .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();

    // CR 601.2c: only the printed target is announced while casting.
    let WaitingFor::TargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the printed planeswalker targets while casting: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(
        selection
            .current_legal_targets
            .contains(&TargetRef::Object(victim)),
        "the opposing victim must be a legal printed target"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .unwrap();
    // "Any number of": every remaining slot is optional, and is skipped so that
    // exactly one planeswalker is destroyed.
    for _ in 0..8 {
        let WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            break;
        };
        assert!(
            target_slots[selection.current_slot].optional,
            "every slot after the first must be optional for \"any number of\" targets"
        );
        runner
            .act(GameAction::ChooseTarget { target: None })
            .unwrap();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "all target slots must be answered before the spell is on the stack: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, spell);
    assert_eq!(
        entry
            .ability()
            .expect("the cast spell must carry its ability")
            .targets,
        vec![TargetRef::Object(victim)],
        "exactly one planeswalker must be announced as the victim"
    );

    pass_priority_to_prompt(&mut runner, "The Elderspell");
    // CR 701.8a: the announced planeswalker was destroyed before the choice.
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&spared].zone, Zone::Battlefield);
    // CR 608.2d: only now does the controller choose, among their own walkers.
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        up_to,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the untargeted planeswalker choice during resolution: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, spell);
    assert_eq!(*count, 1);
    assert!(!*up_to);
    assert_eq!(
        id_set(cards),
        id_set(&[own_low, own_high]),
        "only the controller's own surviving planeswalkers may be offered"
    );
    assert!(!cards.contains(&victim));
    assert!(!cards.contains(&spared));
    assert_eq!(loyalty(&runner, own_low), 5);
    assert_eq!(loyalty(&runner, own_high), 6);
    assert_eq!(loyalty(&runner, spared), 7);

    runner
        .act(GameAction::SelectCards {
            cards: vec![own_high],
        })
        .unwrap();
    assert_eq!(
        loyalty(&runner, own_high),
        8,
        "two loyalty counters for the one planeswalker destroyed this way"
    );
    assert_eq!(loyalty(&runner, own_low), 5);
    assert_eq!(loyalty(&runner, spared), 7);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_resolution_settled(&runner, "The Elderspell");
}

const BRUDICLAD_ORACLE: &str = "Creature tokens you control have haste.\nAt the beginning of combat on your turn, create a 2/1 blue Phyrexian Myr artifact creature token. Then you may choose a token you control. If you do, each other token you control becomes a copy of that token.";
const BRUDICLAD_NAME: &str = "Brudiclad, Telchor Engineer";
const MYR_NAME: &str = "Phyrexian Myr Token";

struct BrudicladBoard {
    runner: GameRunner,
    brudiclad: ObjectId,
    /// A pre-existing token P0 controls, distinguishable from the new Myr.
    river_spirit: ObjectId,
    /// A token the opponent controls: never offered, never copied over.
    opposing_token: ObjectId,
}

/// Brudiclad's beginning-of-combat trigger has created its Myr token and is
/// parked on the optional "you may choose a token you control" prompt.
fn brudiclad_at_optional_choice() -> (BrudicladBoard, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let brudiclad = scenario
        .add_creature_from_oracle(P0, BRUDICLAD_NAME, 4, 4, BRUDICLAD_ORACLE)
        .as_artifact_creature()
        .as_legendary()
        .with_subtypes(vec!["Phyrexian", "Artificer"])
        .id();
    let river_spirit = scenario.add_creature(P0, "River Spirit", 1, 1).id();
    let opposing_token = scenario.add_creature(P1, "Opposing Token", 3, 3).id();
    let mut runner = scenario.build();
    // `GameScenario` has no token helper: flag the staged creatures as tokens.
    for token in [river_spirit, opposing_token] {
        runner.state_mut().objects.get_mut(&token).unwrap().is_token = true;
    }

    runner.advance_to_phase(Phase::BeginCombat);
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, brudiclad);
    let myr_count = |runner: &GameRunner| {
        runner
            .state()
            .battlefield
            .iter()
            .filter(|id| runner.state().objects[*id].name == MYR_NAME)
            .count()
    };
    assert_eq!(myr_count(&runner), 0, "the Myr is created by the trigger");

    pass_priority_to_prompt(&mut runner, "Brudiclad trigger");
    let WaitingFor::OptionalEffectChoice {
        player, source_id, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the optional token choice during resolution: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, brudiclad);
    // The token exists before the optional instruction is answered.
    assert_eq!(myr_count(&runner), 1, "exactly one Myr must be created");
    let myr = *runner
        .state()
        .battlefield
        .iter()
        .find(|id| runner.state().objects[*id].name == MYR_NAME)
        .expect("the Myr token must be on the battlefield");
    let myr_object = &runner.state().objects[&myr];
    assert!(myr_object.is_token);
    assert_eq!(myr_object.controller, P0);
    assert_eq!(
        (
            myr_object.power(Reader::Outside),
            myr_object.toughness(Reader::Outside)
        ),
        (Some(2), Some(1))
    );

    (
        BrudicladBoard {
            runner,
            brudiclad,
            river_spirit,
            opposing_token,
        },
        myr,
    )
}

/// Layers are evaluated before the characteristics of a copy are read.
fn name_and_pt(runner: &mut GameRunner, id: ObjectId) -> (String, Option<i32>, Option<i32>) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    let object = &runner.state().objects[&id];
    (
        object.name.clone(),
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

/// Brudiclad: the bare "you may choose a token you control" follows the token
/// creation in the same chain (CR 115.10a + CR 608.2d). Accepting offers only
/// the controller's own tokens, and "each other token you control becomes a copy
/// of that token" (CR 707.2) turns the other own token into a copy.
#[test]
fn brudiclad_optional_token_choice_offers_new_token_and_copies_on_accept() {
    let (
        BrudicladBoard {
            mut runner,
            brudiclad,
            river_spirit,
            opposing_token,
        },
        myr,
    ) = brudiclad_at_optional_choice();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "accepting must prompt for the token to copy: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, brudiclad);
    assert_eq!(*count, 1);
    assert_eq!(
        id_set(cards),
        id_set(&[myr, river_spirit]),
        "exactly the controller's tokens, including the one just created"
    );
    assert!(!cards.contains(&brudiclad));
    assert!(!cards.contains(&opposing_token));
    // Before the choice, the other token is still itself.
    assert_eq!(
        name_and_pt(&mut runner, river_spirit),
        ("River Spirit".to_string(), Some(1), Some(1))
    );

    runner
        .act(GameAction::SelectCards { cards: vec![myr] })
        .unwrap();
    assert_eq!(
        name_and_pt(&mut runner, river_spirit),
        (MYR_NAME.to_string(), Some(2), Some(1)),
        "the other own token must become a copy of the chosen Myr"
    );
    assert_eq!(
        name_and_pt(&mut runner, myr),
        (MYR_NAME.to_string(), Some(2), Some(1))
    );
    assert_eq!(
        name_and_pt(&mut runner, opposing_token),
        ("Opposing Token".to_string(), Some(3), Some(3)),
        "the opponent's token is not \"a token you control\""
    );
    assert_eq!(
        name_and_pt(&mut runner, brudiclad),
        (BRUDICLAD_NAME.to_string(), Some(4), Some(4)),
        "Brudiclad is not a token and keeps its own characteristics"
    );
    assert_resolution_settled(&runner, "Brudiclad accepted");
}

/// Brudiclad, declined: the optional choice is made as the trigger resolves
/// (CR 603.5) and no token is chosen, so nothing becomes a copy even though two
/// eligible tokens are on the board.
#[test]
fn brudiclad_optional_token_choice_decline_skips_copy() {
    let (
        BrudicladBoard {
            mut runner,
            brudiclad,
            river_spirit,
            opposing_token,
        },
        myr,
    ) = brudiclad_at_optional_choice();
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    // Priority (not ChooseFromZoneChoice) is the declined-path boundary.
    assert_resolution_settled(&runner, "Brudiclad declined");
    assert_eq!(
        name_and_pt(&mut runner, river_spirit),
        ("River Spirit".to_string(), Some(1), Some(1)),
        "declining must leave the other own token unchanged"
    );
    assert_eq!(
        name_and_pt(&mut runner, myr),
        (MYR_NAME.to_string(), Some(2), Some(1))
    );
    assert_eq!(
        name_and_pt(&mut runner, opposing_token),
        ("Opposing Token".to_string(), Some(3), Some(3))
    );
    assert_eq!(
        name_and_pt(&mut runner, brudiclad),
        (BRUDICLAD_NAME.to_string(), Some(4), Some(4))
    );
}

const CANOPTEK_WRAITH_ORACLE: &str = "Wraith Form — This creature can't be blocked.\nTransdimensional Scout — When this creature deals combat damage to a player, you may pay {3} and sacrifice it. If you do, choose a land you control. Then search your library for up to two basic land cards which have the same name as the chosen land, put them onto the battlefield tapped, then shuffle.";

struct WraithBoard {
    runner: GameRunner,
    wraith: ObjectId,
    own_lands: Vec<ObjectId>,
    opposing_land: ObjectId,
    library_plains: [ObjectId; 2],
    library_island: ObjectId,
}

/// The Wraith has connected with P1 and its trigger is parked on the optional
/// "you may pay {3} and sacrifice it" prompt. P0 controls one basic land per
/// entry of `own_land_colors`; P1 controls a land; P0's library holds exactly
/// two basic Plains and one basic Island.
fn wraith_at_payment_prompt(own_land_colors: &[ManaColor]) -> WraithBoard {
    wraith_board_at_payment_prompt(own_land_colors, false)
}

/// As above; with `good_day`, P0 first casts A Good Day to Die on the Wraith in
/// the main phase (paid with the board's Black land, which `own_land_colors`
/// must include), so a delayed "when that creature dies this turn" trigger is
/// waiting when the Wraith is sacrificed.
fn wraith_board_at_payment_prompt(own_land_colors: &[ManaColor], good_day: bool) -> WraithBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let day = good_day.then(|| {
        let db =
            engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read(
            )
            .expect("the committed card-data fixture carries A Good Day to Die");
        scenario.add_real_card(P0, "A Good Day to Die", Zone::Hand, &db)
    });
    let wraith = scenario
        .add_creature_from_oracle(P0, "Canoptek Wraith", 2, 1, CANOPTEK_WRAITH_ORACLE)
        .as_artifact_creature()
        .with_subtypes(vec!["Wraith"])
        .id();
    let mut own_lands = Vec::new();
    for color in own_land_colors {
        own_lands.push(scenario.add_basic_land(P0, *color));
    }
    let opposing_land = scenario.add_basic_land(P1, ManaColor::Green);
    let plains_a = scenario.add_land_to_library_top(P0, "Plains").id();
    let plains_b = scenario.add_land_to_library_top(P0, "Plains").id();
    let island = scenario.add_land_to_library_top(P0, "Island").id();
    let mut runner = scenario.build();
    // `add_land_to_library_top` only sets the Land type: a basic-land search
    // also needs the Basic supertype and the name-matching land subtype.
    for (id, subtype) in [
        (plains_a, "Plains"),
        (plains_b, "Plains"),
        (island, "Island"),
    ] {
        let object = runner.state_mut().objects.get_mut(&id).unwrap();
        object.card_types.supertypes.push(Supertype::Basic);
        object.card_types.subtypes.push(subtype.to_string());
        object.base_card_types = object.card_types.clone();
    }
    assert_eq!(
        runner.state().players[P0.0 as usize].library.len(),
        3,
        "the staged lands must be P0's entire library"
    );

    if let Some(day) = day {
        runner.cast(day).target_object(wraith).commit();
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&day].zone,
            Zone::Graveyard,
            "reach guard: A Good Day to Die resolved"
        );
        assert!(
            runner.state().delayed_triggers.iter().any(|trigger| {
                trigger.source_id == day
                    && matches!(&trigger.condition,
                        DelayedTriggerCondition::WheneverEvent {
                            trigger: head,
                            expiry: engine::types::ability::WheneverEventExpiry::EndOfTurn,
                        } if head.destination == Some(Zone::Graveyard))
                    && trigger
                        .ability
                        .context
                        .delayed_watch_incarnation
                        .is_some_and(|pin| {
                            pin.object_id == wraith
                                && pin.incarnation == runner.state().objects[&wraith].incarnation
                        })
            }),
            "reach guard: A Good Day to Die installed its delayed death trigger"
        );
    }
    run_combat(&mut runner, vec![wraith], vec![]);
    // Reach guard: the unblocked Wraith connected, so its trigger exists.
    assert_eq!(
        runner.life(P1),
        if good_day { 16 } else { 18 },
        "the Wraith must deal its combat damage"
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, wraith);
    pass_priority_to_prompt(&mut runner, "Canoptek Wraith trigger");
    let WaitingFor::OptionalEffectChoice {
        player, source_id, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the optional payment prompt: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, wraith);

    WraithBoard {
        runner,
        wraith,
        own_lands,
        opposing_land,
        library_plains: [plains_a, plains_b],
        library_island: island,
    }
}

/// Canoptek Wraith: "you may pay {3} and sacrifice it. If you do, choose a land
/// you control" (CR 118.12 + CR 701.21a). Declining reaches neither the land
/// choice nor the search; paying offers exactly the controller's lands
/// (CR 115.10a and CR 608.2d), then searches for basic lands with the chosen
/// land's name (CR 701.23a) and puts them onto the battlefield tapped.
#[test]
fn canoptek_wraith_declined_payment_gives_no_land_choice_and_paid_payment_offers_own_lands() {
    // Declined. Three own lands with different names: a wrongly reached choice
    // would prompt rather than bind silently to a lone candidate. Three (not
    // two) because the {3} offer must be genuinely payable for the prompt to
    // surface at all (CR 118.3 + CR 608.2d feasibility gate); with two lands
    // the offer is never made and there is no decline leg to exercise.
    let WraithBoard {
        mut runner,
        wraith,
        own_lands,
        opposing_land,
        library_plains,
        library_island,
    } = wraith_at_payment_prompt(&[ManaColor::White, ManaColor::Blue, ManaColor::Black]);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert_resolution_settled(&runner, "Canoptek Wraith declined");
    assert_eq!(runner.state().objects[&wraith].zone, Zone::Battlefield);
    for land in own_lands.iter().chain([&opposing_land]) {
        assert_eq!(runner.state().objects[land].zone, Zone::Battlefield);
        assert!(
            !runner.state().objects[land].tapped,
            "declining must not pay {{3}}"
        );
    }
    for card in library_plains.iter().chain([&library_island]) {
        assert_eq!(runner.state().objects[card].zone, Zone::Library);
    }

    // Paid. Five own lands of distinct names, enough to pay {3}.
    let WraithBoard {
        mut runner,
        wraith,
        own_lands,
        opposing_land,
        library_plains,
        library_island,
    } = wraith_at_payment_prompt(&[
        ManaColor::White,
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::Red,
        ManaColor::Green,
    ]);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    // CR 701.21a: the Wraith was sacrificed as part of the payment.
    assert_eq!(runner.state().objects[&wraith].zone, Zone::Graveyard);
    let tapped_for_payment = own_lands
        .iter()
        .filter(|land| runner.state().objects[*land].tapped)
        .count();
    assert_eq!(tapped_for_payment, 3, "{{3}} must have been paid");
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "paying must prompt for the land to name: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, wraith);
    assert_eq!(*count, 1);
    assert_eq!(
        id_set(cards),
        id_set(&own_lands),
        "exactly the controller's lands, tapped or not"
    );
    assert!(!cards.contains(&opposing_land));
    assert!(!cards.contains(&wraith));

    let chosen_land = own_lands[0];
    assert_eq!(runner.state().objects[&chosen_land].name, "Plains");
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen_land],
        })
        .unwrap();
    let WaitingFor::SearchChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the chosen land must lead to a library search: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        id_set(cards),
        id_set(&library_plains),
        "only basic lands with the chosen land's name may be found"
    );
    assert!(!cards.contains(&library_island));
    assert_eq!(*count, 2);
    assert!(*up_to);

    runner
        .act(GameAction::SelectCards {
            cards: library_plains.to_vec(),
        })
        .unwrap();
    for plains in library_plains {
        assert_eq!(runner.state().objects[&plains].zone, Zone::Battlefield);
        assert!(
            runner.state().objects[&plains].tapped,
            "the found lands enter tapped"
        );
        assert_eq!(runner.state().objects[&plains].controller, P0);
    }
    assert_eq!(runner.state().objects[&library_island].zone, Zone::Library);
    assert_eq!(
        runner.state().players[P0.0 as usize]
            .library
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![library_island],
        "only the unfound Island remains in the library"
    );
    assert_eq!(runner.state().objects[&wraith].zone, Zone::Graveyard);
    assert_resolution_settled(&runner, "Canoptek Wraith paid");
}

// ---------------------------------------------------------------------------
// Crush Underfoot ({1}{R} Kindred Instant — Giant): "Choose a Giant creature you
// control. It deals damage equal to its power to target creature." The printed
// "target creature" recipient is the spell's announced target (CR 601.2c). The
// parser binds that recipient to the chosen Giant (upstream issue #10688), so the
// Giant choice is the only announcement the lowered spell has left. Moving it to
// resolution would let the spell be cast with no legal recipient, so it keeps the
// cast-time timing it had before the bare-choice change. The card is loaded from
// the committed card-data fixture; the creatures around it are test bodies.
// ---------------------------------------------------------------------------

/// Builds a main-phase board with Crush Underfoot in P0's hand and two red
/// sources, adds `creatures` (controller, name, Giant subtype or not), and tries to
/// cast the spell.
fn cast_crush_underfoot(
    creatures: &[(PlayerId, &str, bool)],
) -> (GameRunner, ObjectId, Vec<ObjectId>, Result<(), String>) {
    let db = load_db().expect("the committed card-data fixture carries Crush Underfoot");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature_ids: Vec<ObjectId> = creatures
        .iter()
        .map(|&(controller, name, giant)| {
            let mut creature = scenario.add_creature(controller, name, 4, 8);
            if giant {
                creature.with_subtypes(vec!["Giant"]);
            }
            creature.id()
        })
        .collect();
    scenario.add_basic_land(P0, ManaColor::Red);
    scenario.add_basic_land(P0, ManaColor::Red);
    let spell = scenario.add_real_card(P0, "Crush Underfoot", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let card_id = runner.state().objects[&spell].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|_| ())
        .map_err(|error| format!("{error:?}"));
    (runner, spell, creature_ids, result)
}

/// CR 601.2c: with no creature on the battlefield the spell has no legal
/// recipient, so it cannot be cast. A Giant choice moved to resolution would let
/// it be cast on an empty board. Reach guard: the same card is castable once a
/// Giant is present (`crush_underfoot_announces_its_giant_at_cast`).
#[test]
fn crush_underfoot_is_rejected_at_cast_with_no_creature_to_announce() {
    let (runner, spell, _, result) = cast_crush_underfoot(&[]);
    let error = result.expect_err("no creature on the battlefield: no legal recipient");
    assert!(error.contains("No legal targets available"), "{error}");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    assert!(runner.state().stack.is_empty());

    // The unchanged baseline, pinned as such and not as a rules claim: the Giant
    // choice is still announced at cast, so a battlefield with creatures but no
    // Giant of P0's is rejected too. By the rules only the "target creature"
    // recipient has to exist at cast; #10688 tracks the recipient binding.
    let (runner, spell, _, result) =
        cast_crush_underfoot(&[(P0, "Bear", false), (P1, "Opposing Giant", true)]);
    let error = result.expect_err("the Giant choice is announced at cast");
    assert!(error.contains("No legal targets available"), "{error}");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
}

/// What the Giant choice does: it is announced as Crush Underfoot is cast, among
/// the Giants P0 controls only (the opponent's Giant and P0's non-Giant are not
/// offered), and the spell then waits on the stack with that Giant as its only
/// announced choice. It is not deferred to a resolution-time prompt.
#[test]
fn crush_underfoot_announces_its_giant_at_cast() {
    let (mut runner, spell, ids, result) = cast_crush_underfoot(&[
        (P0, "First Giant", true),
        (P0, "Second Giant", true),
        (P0, "Bear", false),
        (P1, "Opposing Giant", true),
    ]);
    result.expect("a Giant P0 controls makes the spell castable");
    let [first_giant, second_giant, ..] = ids[..] else {
        unreachable!("four creatures were added");
    };
    let WaitingFor::TargetSelection {
        player, selection, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Giant to be chosen as the spell is cast: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        selection
            .current_legal_targets
            .iter()
            .cloned()
            .collect::<HashSet<_>>(),
        HashSet::from([
            TargetRef::Object(first_giant),
            TargetRef::Object(second_giant)
        ]),
        "only the Giants P0 controls are offered"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(second_giant)),
        })
        .expect("choose the second Giant");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, spell);
    let head = entry
        .ability()
        .expect("Crush Underfoot must be on the stack");
    assert!(matches!(head.effect, Effect::TargetOnly { .. }));
    assert_eq!(
        head.target_choice_timing,
        TargetChoiceTiming::Stack,
        "the Giant choice must not move to resolution while it is the spell's only announcement"
    );
    assert_eq!(head.targets, vec![TargetRef::Object(second_giant)]);
}

// ---------------------------------------------------------------------------
// Armed and Armored ({1}{W} Instant): "Vehicles you control become artifact
// creatures until end of turn. Choose a Dwarf you control. Attach any number of
// Equipment you control to it." The Dwarf is chosen as the spell resolves
// (CR 608.2d), not announced (CR 115.10a), so a Dwarf with shroud can be chosen.
// The card is loaded from the committed card-data fixture; the permanents
// around it are test bodies.
// ---------------------------------------------------------------------------

#[test]
fn armed_and_armored_chooses_its_dwarf_at_resolution_and_attaches_to_it() {
    let db = load_db().expect("the committed card-data fixture carries Armed and Armored");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shroud_dwarf = scenario
        .add_creature(P0, "Shroud Dwarf", 2, 2)
        .with_subtypes(vec!["Dwarf"])
        .with_keyword(Keyword::Shroud)
        .id();
    let other_dwarf = scenario
        .add_creature(P0, "Other Dwarf", 1, 1)
        .with_subtypes(vec!["Dwarf"])
        .id();
    let non_dwarf = scenario.add_creature(P0, "Non-Dwarf", 3, 3).id();
    let opposing_dwarf = scenario
        .add_creature(P1, "Opposing Dwarf", 2, 2)
        .with_subtypes(vec!["Dwarf"])
        .id();
    let equipment: Vec<ObjectId> = ["First Equipment", "Second Equipment"]
        .iter()
        .map(|name| {
            scenario
                .add_artifact_from_oracle(P0, name, "Equip {1}")
                .with_subtypes(vec!["Equipment"])
                .id()
        })
        .collect();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let spell = scenario.add_real_card(P0, "Armed and Armored", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // CR 115.10a: nothing is announced while casting.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    pass_priority_to_prompt(&mut runner, "Armed and Armored's Dwarf choice");
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the resolution Dwarf choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, spell);
    assert_eq!(*count, 1);
    assert_eq!(
        id_set(cards),
        id_set(&[shroud_dwarf, other_dwarf]),
        "only P0's Dwarves are offered; the shroud Dwarf is among them"
    );
    assert!(!cards.contains(&non_dwarf) && !cards.contains(&opposing_dwarf));
    runner
        .act(GameAction::SelectCards {
            cards: vec![shroud_dwarf],
        })
        .unwrap();
    // CR 608.2c: then "attach any number of Equipment you control to it".
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Equipment choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(*up_to, "any number of Equipment");
    assert_eq!(id_set(cards), id_set(&equipment));
    runner
        .act(GameAction::SelectCards {
            cards: equipment.clone(),
        })
        .unwrap();
    for item in &equipment {
        assert_eq!(
            runner.state().objects[item].attached_to,
            Some(AttachTarget::Object(shroud_dwarf)),
            "each Equipment is attached to the chosen shroud Dwarf"
        );
    }
    assert_resolution_settled(&runner, "Armed and Armored");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------------------
// Sakashima's Will ({3}{U} Sorcery), mode 2: "Choose a creature you control.
// Each other creature you control becomes a copy of that creature until end of
// turn." The creature is chosen as the spell resolves (CR 608.2d), so a creature
// with shroud can be chosen, and the others become copies of it (CR 707.2). The
// card is loaded from the committed card-data fixture; the creatures are test
// bodies.
// ---------------------------------------------------------------------------

#[test]
fn sakashimas_will_second_mode_chooses_the_original_at_resolution() {
    let db = load_db().expect("the committed card-data fixture carries Sakashima's Will");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let original = scenario
        .add_creature(P0, "Shroud original", 5, 6)
        .with_keyword(Keyword::Shroud)
        .id();
    let other = scenario.add_creature(P0, "Other creature", 1, 1).id();
    let opposing = scenario.add_creature(P1, "Opposing creature", 2, 2).id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let spell = scenario.add_real_card(P0, "Sakashima's Will", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModeChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .unwrap();
    // CR 115.10a: the chosen mode announces nothing.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    pass_priority_to_prompt(&mut runner, "Sakashima's Will's creature choice");
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the resolution creature choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, spell);
    assert_eq!(*count, 1);
    assert_eq!(id_set(cards), id_set(&[original, other]));
    runner
        .act(GameAction::SelectCards {
            cards: vec![original],
        })
        .unwrap();
    assert_resolution_settled(&runner, "Sakashima's Will");
    assert_eq!(
        name_and_pt(&mut runner, other),
        ("Shroud original".to_string(), Some(5), Some(6)),
        "the other creature P0 controls becomes a copy of the chosen one"
    );
    assert_eq!(
        name_and_pt(&mut runner, opposing),
        ("Opposing creature".to_string(), Some(2), Some(2)),
        "an opponent's creature is untouched"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------------------
// Turbocharged Escape, Goliath Hatchery and Ascent of the Worthy: three printed
// cards whose bare "choose a <object> you control" now resolves as the effect is
// applied (CR 608.2d). Each also prints an instruction the parser leaves
// unimplemented, so each stays unsupported; these rows pin only the choice: it
// is not announced, it offers only the controller's own objects (one with shroud
// included), and answering it lets the resolution finish. Each card is loaded
// from the committed card-data fixture; the permanents are test bodies.
// ---------------------------------------------------------------------------

/// Answer the resolution-time creature/permanent choice with `pick`, asserting the
/// offered set first.
fn answer_resolution_choice(
    runner: &mut GameRunner,
    source: ObjectId,
    offered: &[ObjectId],
    pick: ObjectId,
    what: &str,
) {
    pass_priority_to_prompt(runner, what);
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "{what}: expected the resolution choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "{what}");
    assert_eq!(*source_id, source, "{what}");
    assert_eq!(*count, 1, "{what}");
    assert_eq!(id_set(cards), id_set(offered), "{what}: the offered set");
    assert!(offered.contains(&pick), "{what}: the answer is offered");
    runner
        .act(GameAction::SelectCards { cards: vec![pick] })
        .unwrap();
}

#[test]
fn turbocharged_escape_offers_the_casters_vehicles_at_resolution() {
    let db = load_db().expect("the committed card-data fixture carries Turbocharged Escape");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vehicle = scenario
        .add_artifact_from_oracle(P0, "Own Vehicle", "")
        .with_subtypes(vec!["Vehicle"])
        .id();
    let shroud_vehicle = scenario
        .add_artifact_from_oracle(P0, "Shroud Vehicle", "")
        .with_subtypes(vec!["Vehicle"])
        .with_keyword(Keyword::Shroud)
        .id();
    scenario
        .add_artifact_from_oracle(P1, "Opposing Vehicle", "")
        .with_subtypes(vec!["Vehicle"]);
    let victim = scenario.add_creature(P0, "Non-Vehicle creature", 2, 2).id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let spell = scenario.add_real_card(P0, "Turbocharged Escape", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // CR 115.10a: nothing is announced while casting.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    answer_resolution_choice(
        &mut runner,
        spell,
        &[vehicle, shroud_vehicle],
        shroud_vehicle,
        "Turbocharged Escape",
    );
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_resolution_settled(&runner, "Turbocharged Escape");
}

#[test]
fn goliath_hatchery_upkeep_trigger_offers_the_controllers_creatures_at_resolution() {
    let db = load_db().expect("the committed card-data fixture carries Goliath Hatchery");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Untap);
    let hatchery = scenario.add_real_card(P0, "Goliath Hatchery", Zone::Battlefield, db);
    let shroud = scenario
        .add_creature(P0, "Shroud creature", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let other = scenario.add_creature(P0, "Other creature", 1, 1).id();
    scenario.add_creature(P1, "Opposing creature", 3, 3);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // Corrupted: an opponent has three or more poison counters.
    runner.state_mut().players[P1.0 as usize].poison_counters = 3;
    for _ in 0..16 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        if runner.state().phase == Phase::Upkeep && !runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().phase, Phase::Upkeep, "reached P0's upkeep");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the corrupted trigger is on the stack"
    );
    answer_resolution_choice(
        &mut runner,
        hatchery,
        &[shroud, other],
        shroud,
        "Goliath Hatchery",
    );
    assert_resolution_settled(&runner, "Goliath Hatchery");
}

#[test]
fn ascent_of_the_worthy_first_chapter_offers_the_controllers_creatures_at_resolution() {
    let db = load_db().expect("the committed card-data fixture carries Ascent of the Worthy");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    let saga = scenario.add_real_card(P0, "Ascent of the Worthy", Zone::Battlefield, db);
    scenario.with_counter(saga, CounterType::Lore, 0);
    // The draw step precedes the precombat main phase.
    scenario.add_card_to_library_top(P0, "Library card");
    let shroud = scenario
        .add_creature(P0, "Shroud creature", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let other = scenario.add_creature(P0, "Other creature", 1, 1).id();
    scenario.add_creature(P1, "Opposing creature", 3, 3);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CR 715.3c: a lore counter is added as the precombat main phase begins, and
    // chapter I triggers.
    runner.advance_to_phase(Phase::PreCombatMain);
    answer_resolution_choice(
        &mut runner,
        saga,
        &[shroud, other],
        shroud,
        "Ascent of the Worthy",
    );
    assert_resolution_settled(&runner, "Ascent of the Worthy");
}

/// CR 601.2c + CR 701.14a: "Choose a creature you control. It fights target
/// creature you don't control." The fight resolves its fighters from the chain's
/// announced slots, so the chosen creature must stay announced at cast (not moved
/// to resolution) or the fight silently does nothing. Synthetic Oracle: no printed
/// card pairs a bare choice with a fight; the nearest printed shapes are Crush
/// Underfoot (a bare choice feeding a printed target) and the Fight cards that
/// choose both fighters.
#[test]
fn bare_choice_feeding_a_fight_is_announced_and_the_fight_happens() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fighter = scenario.add_creature(P0, "Own fighter", 4, 8).id();
    scenario.add_creature(P0, "Other own creature", 1, 1);
    let victim = scenario.add_creature(P1, "Opposing creature", 2, 8).id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic fight",
            true,
            "Choose a creature you control. It fights target creature you don't control.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // Both picks are announced as the spell is cast: the chosen creature and the
    // opposing creature it fights.
    let mut announced = Vec::new();
    for _ in 0..4 {
        let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
            break;
        };
        let pick = [fighter, victim]
            .into_iter()
            .map(TargetRef::Object)
            .find(|target| selection.current_legal_targets.contains(target))
            .expect("a legal announcement");
        announced.push(pick.clone());
        runner
            .act(GameAction::ChooseTarget { target: Some(pick) })
            .unwrap();
    }
    assert_eq!(
        announced,
        vec![TargetRef::Object(fighter), TargetRef::Object(victim)],
        "the chosen creature and the fought creature are both announced while casting"
    );
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert_resolution_settled(&runner, "the fight spell");
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        4,
        "the chosen creature dealt damage equal to its power in the fight"
    );
    assert_eq!(
        runner.state().objects[&fighter].damage_marked(Reader::Outside),
        2,
        "the fought creature dealt damage back"
    );
}

/// CR 603.7c + CR 601.2c: "Choose a creature you control. Untap it. Sacrifice it at
/// the beginning of the next end step. Target creature gets +1/+1 until end of
/// turn." The delayed payload binds "it" from the chain's announced slots, so the
/// chosen creature must stay announced at cast (not moved to resolution) or the
/// payload would bind only the +1/+1 recipient. Synthetic Oracle: no printed card pairs
/// a bare choice, a delayed sacrifice and a printed target.
#[test]
fn bare_choice_feeding_a_delayed_sacrifice_binds_the_chosen_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chosen = scenario.add_creature(P0, "Chosen creature", 2, 2).id();
    let recipient = scenario.add_creature(P1, "Pumped creature", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::Green);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic delayed sacrifice",
            false,
            "Choose a creature you control. Untap it. Sacrifice it at the beginning of the next end step. Target creature gets +1/+1 until end of turn.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    // Both picks are announced as the spell is cast.
    let mut announced = Vec::new();
    for _ in 0..4 {
        let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
            break;
        };
        let pick = [chosen, recipient]
            .into_iter()
            .map(TargetRef::Object)
            .find(|target| {
                selection.current_legal_targets.contains(target) && !announced.contains(target)
            })
            .expect("a legal announcement");
        announced.push(pick.clone());
        runner
            .act(GameAction::ChooseTarget { target: Some(pick) })
            .unwrap();
    }
    assert_eq!(
        announced,
        vec![TargetRef::Object(chosen), TargetRef::Object(recipient)],
        "the chosen creature and the +1/+1 recipient are both announced while casting"
    );
    runner.advance_until_stack_empty();
    assert_resolution_settled(&runner, "the delayed-sacrifice spell");
    // CR 513.1: the delayed trigger fires as the end step begins; no attack is made.
    for _ in 0..60 {
        if runner.state().objects[&chosen].zone != Zone::Battlefield {
            break;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("the turn advances");
    }
    assert_eq!(
        runner.state().objects[&chosen].zone,
        Zone::Graveyard,
        "the delayed sacrifice binds the chosen creature"
    );
    // The payload's "it" binds every announced slot of the chain, the +1/+1
    // recipient included; that multi-slot binding is the lowering's existing
    // behavior (the chain is lowered exactly as before the bare-choice change) and
    // is not asserted here.
}

// ---------------------------------------------------------------------------
// CR 800.4a + CR 608.2d: a player who leaves the game takes the objects they own
// with them, so an open resolution-time choice must not keep offering them.
// Final Showdown's second mode ("Choose a creature you control. It gains
// indestructible until end of turn.") in a three-player game, with P0
// controlling a creature P1 owns.
// ---------------------------------------------------------------------------

const P2: PlayerId = PlayerId(2);

/// Casts Final Showdown's second mode for P0 and passes priority until the
/// resolution-time creature choice is open. P0 controls `own` creatures it owns
/// and one creature that P1 owns.
fn final_showdown_choice_with_a_borrowed_creature(
    own: usize,
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let (runner, spell, own_ids, borrowed, _) =
        final_showdown_choice_in_a_three_player_game(own, &[1], |_| Vec::new());
    (runner, spell, own_ids, borrowed)
}

/// As above, choosing `modes` (0-based) and adding whatever `extra` puts on the
/// battlefield, whose ids are returned last.
fn final_showdown_choice_in_a_three_player_game(
    own: usize,
    modes: &[usize],
    extra: impl FnOnce(&mut GameScenario) -> Vec<ObjectId>,
) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let own_ids: Vec<ObjectId> = (0..own)
        .map(|index| {
            scenario
                .add_creature(P0, &format!("Own creature {index}"), 2, 2)
                .id()
        })
        .collect();
    let borrowed = scenario
        .add_creature(P1, "Borrowed creature", 3, 3)
        .controlled_by(P0)
        .id();
    let extra_ids = extra(&mut scenario);
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Final Showdown", true, FINAL_SHOWDOWN)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::SelectModes {
            indices: modes.to_vec(),
        })
        .unwrap();
    pass_priority_to_prompt(&mut runner, "Final Showdown's creature choice");
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the resolution creature choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let mut offered = own_ids.clone();
    offered.push(borrowed);
    assert_eq!(
        id_set(cards),
        id_set(&offered),
        "reach guard: the borrowed creature is offered while its owner is in the game"
    );
    (runner, spell, own_ids, borrowed, extra_ids)
}

/// With one other candidate left, the departure settles the choice: the remaining
/// creature is the only legal pick, gains indestructible, and the spell finishes
/// resolving (CR 608.2m).
#[test]
fn final_showdown_choice_settles_on_the_remaining_creature_when_an_owner_concedes() {
    let (mut runner, spell, own, borrowed) = final_showdown_choice_with_a_borrowed_creature(1);
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(runner.state().players[1].is_eliminated);
    assert!(!runner.state().players[2].is_eliminated);
    assert_ne!(
        runner
            .state()
            .objects
            .get(&borrowed)
            .map(|object| object.zone),
        Some(Zone::Battlefield),
        "reach guard: the conceding owner's creature left the battlefield"
    );
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![borrowed],
            })
            .is_err(),
        "the departed creature can no longer be chosen"
    );
    assert!(runner.state().objects[&own[0]].has_keyword(&Keyword::Indestructible));
    assert_resolution_settled(&runner, "Final Showdown after the concession");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// With two candidates left, the prompt is re-offered with exactly those, the
/// departed creature is rejected, and a remaining one can be chosen.
#[test]
fn final_showdown_choice_is_reoffered_without_a_conceded_owners_creature() {
    let (mut runner, spell, own, borrowed) = final_showdown_choice_with_a_borrowed_creature(2);
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "the choice stays open for the remaining creatures: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        id_set(cards),
        id_set(&own),
        "only P0's own creatures remain"
    );
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![borrowed],
            })
            .is_err(),
        "the departed creature is rejected"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![own[1]],
        })
        .unwrap();
    assert!(runner.state().objects[&own[1]].has_keyword(&Keyword::Indestructible));
    assert!(!runner.state().objects[&own[0]].has_keyword(&Keyword::Indestructible));
    assert_resolution_settled(&runner, "Final Showdown after the concession");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

/// CR 608.2d: the answer is validated against the objects eligible now, not only
/// the candidates stored when the prompt was raised. No public action changes
/// eligibility while this prompt is open other than a departure (covered above),
/// so this row edits the state directly: a stored candidate stops being P0's.
#[test]
fn final_showdown_choice_rejects_a_stored_candidate_that_is_no_longer_eligible() {
    let (mut runner, _, own, _) = final_showdown_choice_with_a_borrowed_creature(2);
    {
        let object = runner.state_mut().objects.get_mut(&own[0]).unwrap();
        object.base_controller = Some(P1);
        object.controller = P1;
    }
    assert!(
        runner
            .act(GameAction::SelectCards {
                cards: vec![own[0]],
            })
            .is_err(),
        "a creature P0 no longer controls is rejected"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![own[1]],
        })
        .unwrap();
    assert!(runner.state().objects[&own[1]].has_keyword(&Keyword::Indestructible));
}

const ZULAPORT_CUTTHROAT: &str = "Whenever this creature or another creature you control dies, each opponent loses 1 life and you gain 1 life.";

/// CR 603.2 + CR 608.2m: when the departure settles the choice, the spell's
/// remaining instructions run inside the concession and their events still
/// trigger. Final Showdown with modes 2 and 3 ("Destroy all creatures."): P1
/// concedes at P0's choice, P0's remaining creature becomes indestructible, and
/// P2's Zulaport Cutthroat and its other creature die, triggering the Cutthroat
/// twice.
#[test]
fn final_showdown_settled_by_a_concession_still_triggers_on_the_destruction() {
    let (mut runner, spell, own, _, extra) =
        final_showdown_choice_in_a_three_player_game(1, &[1, 2], |scenario| {
            let cutthroat = scenario
                .add_creature_from_oracle(P2, "Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT)
                .id();
            let other = scenario.add_creature(P2, "Other P2 creature", 2, 2).id();
            vec![cutthroat, other]
        });
    let life =
        |runner: &GameRunner, player: PlayerId| runner.state().players[player.0 as usize].life;
    let (p0_life, p2_life) = (life(&runner, P0), life(&runner, P2));
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(runner.state().objects[&own[0]].has_keyword(&Keyword::Indestructible));
    assert_eq!(runner.state().objects[&own[0]].zone, Zone::Battlefield);
    for id in &extra {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Graveyard,
            "P2's creatures are destroyed"
        );
    }
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    // The two death triggers are put on the stack and resolve.
    for _ in 0..12 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && life(&runner, P2) != p2_life
        {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }
    assert_eq!(
        life(&runner, P2),
        p2_life + 2,
        "Zulaport Cutthroat triggered twice"
    );
    assert_eq!(
        life(&runner, P0),
        p0_life - 2,
        "each remaining opponent lost 1 life twice"
    );
    assert_resolution_settled(&runner, "Final Showdown after the concession");
}

/// CR 608.2m + CR 800.4a + CR 117.2e: when the chooser leaves at their own
/// resolution-time choice, they control nothing, so the choice names nothing and
/// the spell's remaining instructions still run before anyone gets priority.
/// Final Showdown with modes 2 and 3: P0 concedes at the choice and the other
/// players' creatures are destroyed. The resulting state survives the engine's
/// save and restore.
#[test]
fn final_showdown_finishes_resolving_when_its_chooser_concedes() {
    let (mut runner, _, _, borrowed, extra) =
        final_showdown_choice_in_a_three_player_game(2, &[1, 2], |scenario| {
            vec![
                scenario.add_creature(P1, "P1 creature", 2, 2).id(),
                scenario.add_creature(P2, "P2 creature", 2, 2).id(),
            ]
        });
    runner.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(runner.state().players[0].is_eliminated);
    for id in &extra {
        assert_eq!(
            runner.state().objects[id].zone,
            Zone::Graveyard,
            "the remaining players' creatures are destroyed"
        );
    }
    // CR 800.4a: the creature P0 still controlled when leaving is exiled.
    assert_eq!(runner.state().objects[&borrowed].zone, Zone::Exile);
    assert!(runner.state().stack.is_empty());
    assert!(
        runner.state().active_ability_continuation_frame().is_none(),
        "the parked choice is retired"
    );
    let WaitingFor::Priority { player } = runner.state().waiting_for else {
        panic!(
            "a living player has priority: {:?}",
            runner.state().waiting_for
        );
    };
    assert_ne!(player, P0);
    let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("state serializes");
    serde_json::from_str::<PersistedGameState>(&json)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable");
}

const DEVOURING_TENDRILS: &str = "Target creature you control deals damage equal to its power to target creature or planeswalker you don't control. When the permanent you don't control dies this turn, you gain 2 life.";

/// CR 603.2 + CR 603.7: an event that happens before a resolution-time choice
/// pauses the spell still triggers a delayed ability. Devouring Tendrils damages an
/// opposing planeswalker without killing it ("When the permanent you don't control
/// dies this turn, you gain 2 life."); The Elderspell then destroys that
/// planeswalker and pauses on "Choose a planeswalker you control". The delayed
/// trigger must fire exactly once, also across a save and restore taken while the
/// choice is open.
#[test]
fn delayed_trigger_fires_for_a_death_before_the_elderspell_choice() {
    for restore_at_choice in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let own_low = scenario
            .add_planeswalker_from_oracle(P0, "Own Low Walker", "Jace", 5, WALKER_ABILITY)
            .id();
        let own_high = scenario
            .add_planeswalker_from_oracle(P0, "Own High Walker", "Chandra", 6, WALKER_ABILITY)
            .id();
        let victim = scenario
            .add_planeswalker_from_oracle(
                P1,
                "Opposing Victim Walker",
                "Liliana",
                4,
                WALKER_ABILITY,
            )
            .id();
        let biter = scenario.add_creature(P0, "Own creature", 1, 1).id();
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario.add_basic_land(P0, ManaColor::Black);
        scenario.add_basic_land(P0, ManaColor::Black);
        let tendrils = scenario
            .add_spell_to_hand_from_oracle(P0, "Devouring Tendrils", false, DEVOURING_TENDRILS)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let elderspell = scenario
            .add_spell_to_hand_from_oracle(P0, "The Elderspell", false, THE_ELDERSPELL)
            .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}"))
            .id();
        let mut runner = scenario.build();
        let life = |runner: &GameRunner| runner.state().players[0].life;
        let starting_life = life(&runner);

        let cast = |runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]| {
            let card_id = runner.state().objects[&spell].card_id;
            runner
                .act(GameAction::CastSpell {
                    object_id: spell,
                    card_id,
                    targets: vec![],
                    payment_mode: CastPaymentMode::Auto,
                })
                .unwrap();
            let mut remaining = targets.iter();
            for _ in 0..8 {
                let WaitingFor::TargetSelection { .. } = &runner.state().waiting_for else {
                    break;
                };
                let target = remaining.next().map(|id| TargetRef::Object(*id));
                runner.act(GameAction::ChooseTarget { target }).unwrap();
            }
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "the spell is on the stack: {:?}",
                runner.state().waiting_for
            );
        };

        cast(&mut runner, tendrils, &[biter, victim]);
        runner.advance_until_stack_empty();
        assert_eq!(
            runner.state().objects[&victim].zone,
            Zone::Battlefield,
            "reach guard: the damaged planeswalker survives Devouring Tendrils"
        );
        assert_eq!(loyalty(&runner, victim), 3);
        assert_eq!(life(&runner), starting_life);

        cast(&mut runner, elderspell, &[victim]);
        pass_priority_to_prompt(&mut runner, "The Elderspell");
        assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
            panic!(
                "reach guard: the mandatory planeswalker choice is open: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(id_set(cards), id_set(&[own_low, own_high]));
        if restore_at_choice {
            let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
                .expect("state serializes");
            let state = serde_json::from_str::<PersistedGameState>(&json)
                .expect("persisted state decodes")
                .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                .expect("persisted state is admissible")
                .finalize_after_rehydration(|_| Ok(()))
                .expect("restored state is publishable");
            runner = GameRunner::from_state(state);
        }
        runner
            .act(GameAction::SelectCards {
                cards: vec![own_high],
            })
            .unwrap();
        assert_eq!(loyalty(&runner, own_high), 8);
        runner.advance_until_stack_empty();
        assert_resolution_settled(&runner, "The Elderspell");
        assert_eq!(
            life(&runner),
            starting_life + 2,
            "the delayed trigger fired exactly once (restore_at_choice = {restore_at_choice})"
        );
    }
}

/// CR 603.7 + CR 608.2m: the delayed-trigger sibling of
/// `final_showdown_settled_by_a_concession_still_triggers_on_the_destruction`.
/// Devouring Tendrils damages P2's creature without killing it; Final Showdown
/// (modes 2 and 3) pauses on P0's choice; P1 concedes, the departure settles the
/// choice and runs "Destroy all creatures", and the delayed "When the permanent
/// you don't control dies this turn, you gain 2 life" fires exactly once.
#[test]
fn delayed_trigger_fires_for_a_death_in_instructions_resumed_by_a_concession() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let own = scenario.add_creature(P0, "Own creature", 1, 1).id();
    let borrowed = scenario
        .add_creature(P1, "Borrowed creature", 3, 3)
        .controlled_by(P0)
        .id();
    let bitten = scenario.add_creature(P2, "P2 creature", 2, 3).id();
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Green);
    let tendrils = scenario
        .add_spell_to_hand_from_oracle(P0, "Devouring Tendrils", false, DEVOURING_TENDRILS)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let showdown = scenario
        .add_spell_to_hand_from_oracle(P0, "Final Showdown", true, FINAL_SHOWDOWN)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    let life = |runner: &GameRunner| runner.state().players[0].life;
    let starting_life = life(&runner);

    let card_id = runner.state().objects[&tendrils].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: tendrils,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    for target in [own, bitten] {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .unwrap();
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&bitten].zone,
        Zone::Battlefield,
        "reach guard: the damaged creature survives Devouring Tendrils"
    );
    assert_eq!(
        runner.state().objects[&bitten].damage_marked(Reader::Outside),
        1
    );

    let card_id = runner.state().objects[&showdown].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: showdown,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::SelectModes {
            indices: vec![1, 2],
        })
        .unwrap();
    pass_priority_to_prompt(&mut runner, "Final Showdown's creature choice");
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "reach guard: the creature choice is open: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(id_set(cards), id_set(&[own, borrowed]));

    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_eq!(runner.state().objects[&bitten].zone, Zone::Graveyard);
    assert!(runner.state().objects[&own].has_keyword(&Keyword::Indestructible));
    for _ in 0..12 {
        if life(&runner) != starting_life && runner.state().stack.is_empty() {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }
    assert_eq!(
        life(&runner),
        starting_life + 2,
        "the delayed trigger fired exactly once"
    );
    assert_resolution_settled(&runner, "Final Showdown after the concession");
}

const DISCIPLINED_DUELIST: &str = "Double strike\nThis creature enters with a shield counter on it. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)";
const HYENA_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";

/// CR 603.7 + CR 616.1: as above, but the instructions the concession resumes pause
/// again. P2 also controls a Disciplined Duelist with its shield counter, enchanted
/// with Hyena Umbra, so "Destroy all creatures" destroys the damaged creature and
/// then asks P2 which replacement applies. The delayed trigger for the first death
/// must survive that second pause, also across a save and restore taken there.
///
/// This row covers retention of the trigger for the death that already happened,
/// not completion of the wipe: the Duelist is the last creature the wipe reaches,
/// and `DestroyAll` does not resume objects after the one a replacement-order
/// prompt interrupted (existing behaviour of the destroy loop, not changed here).
#[test]
fn delayed_trigger_survives_a_second_pause_in_instructions_resumed_by_a_concession() {
    for restore_at_second_pause in [false, true] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        let own = scenario.add_creature(P0, "Own creature", 1, 1).id();
        let borrowed = scenario
            .add_creature(P1, "Borrowed creature", 3, 3)
            .controlled_by(P0)
            .id();
        let bitten = scenario.add_creature(P2, "P2 creature", 2, 3).id();
        let duelist = scenario
            .add_creature_from_oracle(P2, "Disciplined Duelist", 2, 1, DISCIPLINED_DUELIST)
            .id();
        scenario.with_counter(duelist, CounterType::Shield, 1);
        let umbra = scenario
            .add_enchantment_from_oracle(P2, "Hyena Umbra", HYENA_UMBRA)
            .with_subtypes(vec!["Aura"])
            .id();
        for _ in 0..7 {
            scenario.add_basic_land(P0, ManaColor::White);
        }
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario.add_basic_land(P0, ManaColor::Green);
        let tendrils = scenario
            .add_spell_to_hand_from_oracle(P0, "Devouring Tendrils", false, DEVOURING_TENDRILS)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let showdown = scenario
            .add_spell_to_hand_from_oracle(P0, "Final Showdown", true, FINAL_SHOWDOWN)
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&umbra)
            .unwrap()
            .attached_to = Some(AttachTarget::Object(duelist));
        runner
            .state_mut()
            .objects
            .get_mut(&duelist)
            .unwrap()
            .attachments
            .push(umbra);
        runner.state_mut().layers_dirty.mark_full();
        let life = |runner: &GameRunner| runner.state().players[0].life;
        let starting_life = life(&runner);

        let card_id = runner.state().objects[&tendrils].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: tendrils,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        for target in [own, bitten] {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .unwrap();
        }
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().objects[&bitten].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&umbra].attached_to,
            Some(AttachTarget::Object(duelist)),
            "reach guard: the Aura is still attached"
        );

        let card_id = runner.state().objects[&showdown].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: showdown,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        runner
            .act(GameAction::SelectModes {
                indices: vec![1, 2],
            })
            .unwrap();
        pass_priority_to_prompt(&mut runner, "Final Showdown's creature choice");
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
            panic!(
                "reach guard: the creature choice is open: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(id_set(cards), id_set(&[own, borrowed]));

        runner.act(GameAction::Concede { player_id: P1 }).unwrap();
        // CR 701.8a + CR 616.1: a mass destroy is one simultaneous event, so the
        // staged batch of this PR holds the damaged creature until every
        // replacement choice is made; it is not already dead at the second pause.
        assert_eq!(
            runner.state().objects[&bitten].zone,
            Zone::Battlefield,
            "reach guard: the damaged creature is held in the staged batch at the second pause"
        );
        let WaitingFor::ReplacementChoice { player, .. } = &runner.state().waiting_for else {
            panic!(
                "reach guard: the replacement-order prompt is the second pause: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P2);
        assert_eq!(life(&runner), starting_life);
        if restore_at_second_pause {
            let json = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
                .expect("state serializes");
            let state = serde_json::from_str::<PersistedGameState>(&json)
                .expect("persisted state decodes")
                .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
                .expect("persisted state is admissible")
                .finalize_after_rehydration(|_| Ok(()))
                .expect("restored state is publishable");
            runner = GameRunner::from_state(state);
        }
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap();
        for _ in 0..12 {
            if life(&runner) != starting_life && runner.state().stack.is_empty() {
                break;
            }
            if runner.act(GameAction::PassPriority).is_err() {
                break;
            }
        }
        assert_eq!(
            runner.state().objects[&bitten].zone,
            Zone::Graveyard,
            "the held creature is destroyed once the choice is answered"
        );
        assert_eq!(
            runner.state().objects[&duelist].zone,
            Zone::Battlefield,
            "the Duelist survives through whichever replacement was applied"
        );
        assert_eq!(
            life(&runner),
            starting_life + 2,
            "the delayed trigger fired exactly once (restore = {restore_at_second_pause})"
        );
        assert_resolution_settled(&runner, "Final Showdown after the concession");
    }
}

/// CR 603.2 + CR 603.3: the ordinary-answer sibling of the concession rows. P0
/// answers Final Showdown's choice (modes 2 and 3) with Zulaport Cutthroat;
/// "Destroy all creatures" destroys P0's other creature and then pauses on the
/// replacement-order prompt for P1's Disciplined Duelist (shield counter against
/// Hyena Umbra). The Cutthroat's trigger for the death before that second pause
/// must not be lost.
///
/// As with the concession row, this covers retention of the trigger for the death
/// that already happened, not completion of the wipe after the prompt.
#[test]
fn death_trigger_survives_a_second_pause_after_the_choice_is_answered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cutthroat = scenario
        .add_creature_from_oracle(P0, "Zulaport Cutthroat", 1, 1, ZULAPORT_CUTTHROAT)
        .id();
    let other = scenario.add_creature(P0, "Other own creature", 2, 2).id();
    let duelist = scenario
        .add_creature_from_oracle(P1, "Disciplined Duelist", 2, 1, DISCIPLINED_DUELIST)
        .id();
    scenario.with_counter(duelist, CounterType::Shield, 1);
    let umbra = scenario
        .add_enchantment_from_oracle(P1, "Hyena Umbra", HYENA_UMBRA)
        .with_subtypes(vec!["Aura"])
        .id();
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let showdown = scenario
        .add_spell_to_hand_from_oracle(P0, "Final Showdown", true, FINAL_SHOWDOWN)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&umbra)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(duelist));
    runner
        .state_mut()
        .objects
        .get_mut(&duelist)
        .unwrap()
        .attachments
        .push(umbra);
    runner.state_mut().layers_dirty.mark_full();
    let life =
        |runner: &GameRunner, player: PlayerId| runner.state().players[player.0 as usize].life;
    let (p0_life, p1_life) = (life(&runner, P0), life(&runner, P1));

    let card_id = runner.state().objects[&showdown].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: showdown,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::SelectModes {
            indices: vec![1, 2],
        })
        .unwrap();
    pass_priority_to_prompt(&mut runner, "Final Showdown's creature choice");
    runner
        .act(GameAction::SelectCards {
            cards: vec![cutthroat],
        })
        .unwrap();
    // CR 701.8a + CR 616.1: a mass destroy is one simultaneous event, so the
    // staged batch of this PR holds P0's other creature until every replacement
    // choice is made; it is not already dead at the second pause.
    assert_eq!(
        runner.state().objects[&other].zone,
        Zone::Battlefield,
        "reach guard: P0's other creature is held in the staged batch at the second pause"
    );
    let WaitingFor::ReplacementChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "reach guard: the replacement-order prompt is the second pause: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    for _ in 0..12 {
        if life(&runner, P0) != p0_life && runner.state().stack.is_empty() {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }
    assert_eq!(
        runner.state().objects[&other].zone,
        Zone::Graveyard,
        "the held creature is destroyed once the choice is answered"
    );
    assert_eq!(runner.state().objects[&cutthroat].zone, Zone::Battlefield);
    assert_eq!(
        life(&runner, P0),
        p0_life + 1,
        "Zulaport Cutthroat triggered once"
    );
    assert_eq!(life(&runner, P1), p1_life - 1);
    assert_resolution_settled(&runner, "Final Showdown");
}

const COMMANDEER: &str = "You may exile two blue cards from your hand rather than pay this spell's mana cost.\nGain control of target noncreature spell. You may choose new targets for it. (If that spell is an artifact, enchantment, or planeswalker, the permanent enters under your control.)";

/// P0 casts Final Showdown's second mode, P1 gains control of it with
/// Commandeer, and it resolves under P1 until its creature choice is open for
/// P1. P0 controls `own` creatures, P1 two, P2 one. Returns the runner, the
/// spell, P0's creatures and P1's creatures.
fn commandeered_final_showdown_at_the_thiefs_choice(
    own: usize,
) -> (GameRunner, ObjectId, Vec<ObjectId>, Vec<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let own_ids: Vec<ObjectId> = (0..own)
        .map(|index| {
            scenario
                .add_creature(P0, &format!("P0 creature {index}"), 2, 2)
                .id()
        })
        .collect();
    let thief_ids: Vec<ObjectId> = (0..2)
        .map(|index| {
            scenario
                .add_creature(P1, &format!("P1 creature {index}"), 2, 2)
                .id()
        })
        .collect();
    scenario.add_creature(P2, "P2 creature", 2, 2);
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Final Showdown", true, FINAL_SHOWDOWN)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let commandeer = scenario
        .add_spell_to_hand_from_oracle(P1, "Commandeer", true, COMMANDEER)
        .with_mana_cost(parse_mtgjson_mana_cost("{5}{U}{U}"))
        .id();
    for _ in 0..7 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 },
        "reach guard: P1 responds with Final Showdown on the stack"
    );
    runner.cast(commandeer).target_object(spell).commit();
    assert_eq!(
        runner
            .state()
            .objects
            .values()
            .filter(|object| object.controller == P1 && object.tapped)
            .count(),
        7,
        "reach guard: P1 paid Commandeer's printed mana cost with its seven lands"
    );
    for _ in 0..12 {
        if runner.state().objects[&commandeer].zone != Zone::Stack {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::OptionalEffectChoice { .. } => {
                runner.act(GameAction::DecideOptionalEffect { accept: false })
            }
            ref other => panic!("unexpected Commandeer prompt: {other:?}"),
        }
        .expect("Commandeer resolves");
    }
    assert_eq!(
        runner.state().objects[&spell].controller,
        P1,
        "reach guard: CR 613.1b, P1 controls Final Showdown on the stack"
    );
    pass_priority_to_prompt(&mut runner, "the thief's creature choice");
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the thief's creature choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1, "reach guard: the thief is asked");
    assert_eq!(
        id_set(cards),
        id_set(&thief_ids),
        "reach guard: CR 109.5, the thief chooses among the thief's creatures"
    );
    (runner, spell, own_ids, thief_ids)
}

fn stack_resolutions(events: &[GameEvent], spell: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::StackResolved { object_id, .. } if *object_id == spell),
        )
        .count()
}

/// CR 800.4a + CR 109.5 + CR 608.2c: P0 casts Final Showdown ("Choose a creature
/// you control. It gains indestructible until end of turn."), P1 takes control
/// of it with Commandeer, and P1 concedes at the creature choice. P1's control
/// effect ends, so the spell, still resolving on the stack, is P0's again, and
/// "you" is P0: P0 is asked, among P0's creatures. The chosen creature gains
/// indestructible and the spell completes once.
#[test]
fn final_showdown_choice_passes_to_the_caster_when_the_thief_concedes() {
    let (mut runner, spell, own, thief_creatures) =
        commandeered_final_showdown_at_the_thiefs_choice(2);
    let conceded = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert!(runner.state().players[1].is_eliminated);
    assert_eq!(
        runner.state().objects[&spell].controller,
        P0,
        "CR 800.4a: P1's control effect ended"
    );
    assert_eq!(
        stack_resolutions(&conceded.events, spell),
        0,
        "the spell is still resolving"
    );
    let WaitingFor::ChooseFromZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "the choice is put to the spell's controller now: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "CR 109.5: \"you\" is the controller now");
    assert_eq!(
        id_set(cards),
        id_set(&own),
        "the candidates are the creatures P0 controls"
    );
    assert!(thief_creatures.iter().all(|id| !cards.contains(id)));

    let chosen = own[1];
    let answered = runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("P0 chooses");
    evaluate_layers(runner.state_mut());
    assert!(
        runner.state().objects[&chosen].has_keyword(&Keyword::Indestructible),
        "the chosen creature gains indestructible"
    );
    assert!(
        !runner.state().objects[&own[0]].has_keyword(&Keyword::Indestructible),
        "only the chosen creature does"
    );
    assert_eq!(
        stack_resolutions(&answered.events, spell),
        1,
        "the spell completes once"
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().active_ability_continuation_frame().is_none());
    assert_resolution_settled(&runner, "Final Showdown after the thief conceded");
}

/// As above with a single creature under P0's control: it is the only legal
/// pick, so the concession itself binds it and completes the spell.
#[test]
fn final_showdown_choice_binds_the_casters_only_creature_when_the_thief_concedes() {
    let (mut runner, spell, own, _) = commandeered_final_showdown_at_the_thiefs_choice(1);
    let conceded = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    evaluate_layers(runner.state_mut());
    assert!(
        runner.state().objects[&own[0]].has_keyword(&Keyword::Indestructible),
        "P0's only creature gains indestructible"
    );
    assert_eq!(
        stack_resolutions(&conceded.events, spell),
        1,
        "the spell completes once"
    );
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().active_ability_continuation_frame().is_none());
    assert_resolution_settled(&runner, "Final Showdown after the thief conceded");
}

const SOULHERDER: &str = "Whenever a creature is exiled from the battlefield, put a +1/+1 counter on this creature.\nAt the beginning of your end step, you may exile another target creature you control, then return that card to the battlefield under its owner's control.";

/// Answers every scry prompt by keeping the card on top and passes priority
/// until the stack is empty.
fn finish_through_scry(runner: &mut GameRunner) {
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::ScryChoice { cards, .. } => runner.act(GameAction::SelectCards { cards }),
            other => panic!("unexpected prompt: {other:?}"),
        }
        .expect("the action is accepted");
    }
    panic!("the resolution did not finish");
}

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// CR 603.2c: an ability triggers once per occurrence. SYNTHETIC spell text (no
/// printed card has this chain; the nearest printed bare choice with an
/// independent continuation is Final Showdown): "Choose a creature you control.
/// Exile target creature. Scry 1." The exile queues Soulherder's trigger through
/// the zone change's own collection; the scry then pauses the instructions the
/// answered choice resumed. Retaining that span's triggers must not collect the
/// exile a second time.
#[test]
fn zone_change_observer_triggers_once_when_the_answered_choice_pauses_again() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let soulherder = scenario
        .add_creature_from_oracle(P0, "Soulherder", 1, 1, SOULHERDER)
        .id();
    let other = scenario.add_creature(P0, "Other own creature", 2, 2).id();
    let victim = scenario.add_creature(P1, "P1 creature", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_card_to_library_top(P0, "Library card");
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic choose, exile, scry",
            false,
            "Choose a creature you control. Exile target creature. Scry 1.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .expect("the exile target is announced at cast");
    pass_priority_to_prompt(&mut runner, "the creature choice");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "reach guard: the resolution choice is open: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![other] })
        .unwrap();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ScryChoice { .. }),
        "reach guard: the scry is the second pause: {:?}",
        runner.state().waiting_for
    );
    finish_through_scry(&mut runner);
    assert_eq!(
        plus_one_counters(&runner, soulherder),
        1,
        "Soulherder triggered exactly once for the one exile"
    );
}

/// The departure sibling, with and without the second pause. Same SYNTHETIC
/// text (and its prefix without the scry). P0's choice is between its own
/// creature and one borrowed from P1; P1 concedes, the choice settles on the
/// remaining creature, and the resumed instructions exile P2's creature.
/// Soulherder (P2's) must trigger exactly once.
#[test]
fn zone_change_observer_triggers_once_when_a_concession_resumes_the_choice() {
    for text in [
        "Choose a creature you control. Exile target creature. Scry 1.",
        "Choose a creature you control. Exile target creature.",
    ] {
        let mut scenario = GameScenario::new_n_player(3, 7);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature(P0, "Own creature", 2, 2);
        scenario
            .add_creature(P1, "Borrowed creature", 3, 3)
            .controlled_by(P0);
        let soulherder = scenario
            .add_creature_from_oracle(P2, "Soulherder", 1, 1, SOULHERDER)
            .id();
        let victim = scenario.add_creature(P2, "P2 creature", 2, 2).id();
        scenario.add_basic_land(P0, ManaColor::White);
        scenario.add_card_to_library_top(P0, "Library card");
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Synthetic choose, exile", false, text)
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&spell].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: spell,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .unwrap();
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(victim)),
            })
            .expect("the exile target is announced at cast");
        pass_priority_to_prompt(&mut runner, "the creature choice");
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
            panic!(
                "reach guard: the resolution choice is open: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(
            cards.len(),
            2,
            "reach guard: two candidates before the concession"
        );
        runner.act(GameAction::Concede { player_id: P1 }).unwrap();
        assert_eq!(
            runner.state().objects[&victim].zone,
            Zone::Exile,
            "{text}: the concession settled the choice and the exile happened"
        );
        finish_through_scry(&mut runner);
        assert_eq!(
            plus_one_counters(&runner, soulherder),
            1,
            "{text}: Soulherder triggered exactly once for the one exile"
        );
    }
}

/// CR 601.2c: a printed target whose filter binds a prior target ("... that
/// shares a creature type with that creature") is enumerated against the first
/// object slot declared before it. SYNTHETIC spell text (the printed
/// filter-class analogue is Daring Thief): "Choose a creature you control. Tap
/// target artifact. Exile target creature that shares a creature type with that
/// creature." With the artifact target in between, the creature choice must
/// still be announced as the spell is cast, so the dependent target's pool is
/// the creatures sharing a type with the chosen creature, as on the merge base,
/// and not with the artifact.
#[test]
fn first_slot_filter_past_another_target_reads_the_announced_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chosen = scenario
        .add_creature(P0, "Own Elf", 2, 2)
        .with_subtypes(vec!["Elf"])
        .id();
    let elf = scenario
        .add_creature(P1, "Opposing Elf", 2, 2)
        .with_subtypes(vec!["Elf"])
        .id();
    scenario
        .add_creature(P1, "Opposing Goblin", 2, 2)
        .with_subtypes(vec!["Goblin"]);
    let artifact = scenario
        .add_artifact_from_oracle(P1, "Opposing artifact", "")
        .id();
    scenario.add_basic_land(P0, ManaColor::White);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic choose, tap, exile kin",
            false,
            "Choose a creature you control. Tap target artifact. Exile target creature that shares a creature type with that creature.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    // `GameScenario` leaves the creature-type catalog empty; shared creature
    // types are read through it.
    runner.state_mut().all_creature_types = vec!["Elf".into(), "Goblin".into()];
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is castable");
    let legal = |runner: &GameRunner| -> HashSet<TargetRef> {
        let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for else {
            panic!(
                "expected a cast-time announcement: {:?}",
                runner.state().waiting_for
            );
        };
        selection.current_legal_targets.iter().cloned().collect()
    };
    assert_eq!(
        legal(&runner),
        HashSet::from([TargetRef::Object(chosen)]),
        "the creature choice is announced first, among P0's creatures"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .unwrap();
    assert_eq!(
        legal(&runner),
        HashSet::from([TargetRef::Object(artifact)]),
        "reach guard: the artifact target sits between the choice and its reader"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(artifact)),
        })
        .unwrap();
    assert_eq!(
        legal(&runner),
        HashSet::from([TargetRef::Object(chosen), TargetRef::Object(elf)]),
        "the dependent pool is the creatures sharing a type with the chosen Elf"
    );
}

const STORM_KILN_ARTIST: &str = "This creature gets +1/+0 for each artifact you control.\nMagecraft \u{2014} Whenever you cast or copy an instant or sorcery spell, create a Treasure token. (It's an artifact with \"{T}, Sacrifice this token: Add one mana of any color.\")";
const SHOCK: &str = "Shock deals 2 damage to any target.";

/// CR 603.2c: the copy sibling of the departure row above. SYNTHETIC spell text
/// (no printed card has this chain; Final Showdown supplies the bare choice and
/// Twincast the copy instruction): "Choose a creature you control. Copy target
/// spell." P2's Shock is on the stack; P0 controls Storm-Kiln Artist and a
/// creature borrowed from P1. P1 concedes at the choice, the remaining creature
/// is bound, and the resumed instruction copies Shock. The Artist triggers once
/// for P0's cast and once for the copy: two Treasures, not three.
#[test]
fn spell_copy_observer_triggers_once_when_a_concession_resumes_the_choice() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Storm-Kiln Artist", 2, 2, STORM_KILN_ARTIST);
    scenario
        .add_creature(P1, "Borrowed creature", 3, 3)
        .controlled_by(P0);
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P2, ManaColor::Red);
    let shock = scenario
        .add_spell_to_hand_from_oracle(P2, "Shock", true, SHOCK)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Synthetic choose, copy",
            true,
            "Choose a creature you control. Copy target spell.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let mut runner = scenario.build();
    let treasures = |runner: &GameRunner| {
        runner
            .state()
            .objects
            .values()
            .filter(|object| {
                object.zone == Zone::Battlefield
                    && object.controller == P0
                    && object.name == "Treasure Token"
            })
            .count()
    };
    // P2 casts Shock at P0 with priority handed to them.
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 },
        "reach guard: P2 has priority"
    );
    runner.cast(shock).target_player(P0).commit();
    // Priority returns to P0, who responds.
    for _ in 0..3 {
        if runner.state().waiting_for == (WaitingFor::Priority { player: P0 }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().objects[&shock].zone, Zone::Stack);
    runner.cast(spell).target_object(shock).commit();
    // The Artist's cast trigger resolves first, then the spell reaches its choice.
    pass_priority_to_prompt(&mut runner, "the creature choice");
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "reach guard: the resolution choice is open: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        cards.len(),
        2,
        "reach guard: two candidates before the concession"
    );
    assert_eq!(
        treasures(&runner),
        1,
        "reach guard: one Treasure for the cast"
    );
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    for _ in 0..12 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(
        runner.state().stack.is_empty(),
        "everything resolved: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        treasures(&runner),
        2,
        "one Treasure for the cast and exactly one for the copy"
    );
}

/// CR 603.7 + CR 603.3: A Good Day to Die on Canoptek Wraith ("When that creature
/// dies this turn, you draw a card."). The Wraith connects; P0 pays {3} and
/// sacrifices it, which opens the land choice in the same action. The delayed
/// trigger's event (the sacrifice) must not be lost across that pause: after the
/// land is chosen and the search finishes, the draw is put on the stack and
/// resolves exactly once.
#[test]
fn good_day_to_die_draws_once_when_the_wraith_payment_opens_the_land_choice() {
    let WraithBoard {
        mut runner,
        wraith,
        own_lands,
        library_plains,
        ..
    } = wraith_board_at_payment_prompt(
        &[
            ManaColor::White,
            ManaColor::Blue,
            ManaColor::Black,
            ManaColor::Red,
            ManaColor::Green,
        ],
        true,
    );
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_eq!(
        runner.state().objects[&wraith].zone,
        Zone::Graveyard,
        "reach guard: the payment sacrificed the Wraith"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "reach guard: the same action opened the land choice: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![own_lands[0]],
        })
        .unwrap();
    runner
        .act(GameAction::SelectCards {
            cards: library_plains.to_vec(),
        })
        .unwrap();
    for plains in library_plains {
        assert_eq!(
            runner.state().objects[&plains].zone,
            Zone::Battlefield,
            "reach guard: the search finished"
        );
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the delayed draw trigger is on the stack: {:?}",
        runner.state().stack
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before + 1,
        "A Good Day to Die draws exactly one card"
    );
    assert_resolution_settled(&runner, "Canoptek Wraith with A Good Day to Die");
}
