use engine::ai_support::legal_actions;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::casting::legal_target_slots_for_castable_spell;
use engine::game::keywords::has_keyword;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::EngineError;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

#[test]
fn cut_down_targets_crawler_using_hand_size_after_announcement() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for land_count in [2, 3] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let crawler = scenario.add_real_card(P0, "Psychosis Crawler", Zone::Battlefield, db);
        let cut_down = scenario.add_real_card(P0, "Cut Down", Zone::Hand, db);
        for _ in 0..land_count {
            scenario.add_real_card(P0, "Forest", Zone::Hand, db);
        }
        scenario.add_basic_land(P0, ManaColor::Black);
        let mut runner = scenario.build();
        mark_layers_full(runner.state_mut());
        flush_layers(runner.state_mut());

        let power_toughness = |state: &engine::types::game_state::GameState| {
            let obj = &state.objects[&crawler];
            (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
        };
        let original = (Some(land_count + 1), Some(land_count + 1));
        assert_eq!(power_toughness(runner.state()), original);

        let castable = land_count == 2;
        assert_eq!(
            legal_actions(runner.state()).iter().any(|action| matches!(
                action,
                GameAction::CastSpell { object_id, .. } if *object_id == cut_down
            )),
            castable
        );
        let preview = legal_target_slots_for_castable_spell(runner.state(), cut_down);
        if castable {
            assert_eq!(preview.len(), 1);
            assert_eq!(preview[0].legal_targets, [TargetRef::Object(crawler)]);
        } else {
            assert!(preview.is_empty());
        }

        // CR 601.2a + CR 601.2c: The spell leaves the hand before choosing targets.
        let result = runner.act(GameAction::CastSpell {
            object_id: cut_down,
            card_id: runner.state().objects[&cut_down].card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Manual,
        });
        if castable {
            result.expect("announce Cut Down with the 2/2 Crawler as its only target");
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ManaPayment { player: P0, .. }
            ));
            let pending = runner.state().pending_cast.as_ref().expect("pending cast");
            assert_eq!(pending.object_id, cut_down);
            assert_eq!(
                declared_targets_in_chain(&pending.ability),
                [TargetRef::Object(crawler)]
            );
            assert_eq!(power_toughness(runner.state()), (Some(2), Some(2)));
            runner.act(GameAction::CancelCast).expect("cancel Cut Down");
        } else {
            assert!(
                matches!(&result, Err(EngineError::ActionNotAllowed(reason))
                    if reason == "No legal targets available"),
                "a 3/3 Crawler is outside Cut Down's limit: {result:?}"
            );
        }

        // CR 733.1: A canceled or rejected cast restores the origin-zone contribution.
        assert_eq!(power_toughness(runner.state()), original);
        assert_eq!(runner.state().objects[&cut_down].zone, Zone::Hand);
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().pending_cast.is_none());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));

        if castable {
            let resolved = runner.cast(cut_down).target_object(crawler).resolve();
            resolved.assert_zone(&[crawler, cut_down], Zone::Graveyard);
            assert!(resolved.state().stack.is_empty());
            assert!(matches!(
                resolved.final_waiting_for(),
                WaitingFor::Priority { player: P0 }
            ));
        }
    }
}

#[test]
fn tangletrap_offer_does_not_read_the_hidden_card_beneath_it() {
    let db = crate::support::shared_card_db().expect("card fixture");
    for hidden_card in ["Dark Ritual", "Forest"] {
        for has_flyer in [false, true] {
            let mut scenario = GameScenario::new();
            scenario.at_phase(Phase::PreCombatMain);
            scenario.add_real_card(P0, "Magus of the Future", Zone::Battlefield, db);
            let nocturnus = scenario.add_real_card(P0, "Vampire Nocturnus", Zone::Battlefield, db);
            if has_flyer {
                scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
            }
            let tangletrap = scenario.add_real_card(P0, "Tangletrap", Zone::Library, db);
            let hidden = scenario.add_real_card(P0, hidden_card, Zone::Library, db);
            scenario.add_basic_land(P0, ManaColor::Green);
            scenario.add_basic_land(P0, ManaColor::Green);
            let mut runner = scenario.build();
            mark_layers_full(runner.state_mut());
            flush_layers(runner.state_mut());

            let state = runner.state();
            assert_eq!(
                state
                    .library_of(P0)
                    .iter()
                    .take(2)
                    .copied()
                    .collect::<Vec<_>>(),
                [tangletrap, hidden]
            );
            assert!(!has_keyword(&state.objects[&nocturnus], &Keyword::Flying));
            // CR 401.5: The unknown next card cannot make a targeting mode available.
            assert_eq!(
                legal_actions(state).iter().any(|action| matches!(
                    action,
                    GameAction::CastSpell { object_id, .. } if *object_id == tangletrap
                )),
                has_flyer,
                "visible flyer: {has_flyer}, hidden second card: {hidden_card}"
            );
        }
    }
}
