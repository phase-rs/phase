// Common real-card transactions for integration, hosted WASM and StateUpdate.
use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::sync::Arc;

pub fn record_plays(r: &mut GameRunner) {
    let mut config = r.state().match_config;
    config.loop_detection = engine::types::game_state::LoopDetectionMode::Interactive;
    r.state_mut().set_match_config(config);
}

pub fn pass(r: &mut GameRunner) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::PassPriority).unwrap();
}

pub fn resolve_trigger(r: &mut GameRunner, source: ObjectId) {
    for _ in 0..24 {
        if r.state()
            .stack
            .back()
            .is_some_and(|entry| entry.source_id == source)
        {
            let depth = r.state().stack.len();
            for _ in 0..8 {
                pass(r);
                if r.state().stack.len() < depth
                    || !matches!(r.state().waiting_for, WaitingFor::Priority { .. })
                {
                    return;
                }
            }
            panic!("trigger did not resolve");
        }
        pass(r);
    }
    panic!("missing trigger from {source:?}");
}

pub fn activate_vault(r: &mut GameRunner, source: ObjectId) {
    // CR 605.3b: The activated mana ability resolves immediately.
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    })
    .unwrap();
    assert!(r.state().objects[&source].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 3);
}

pub struct Board {
    pub r: GameRunner,
    pub source: ObjectId,
    pub lands: Vec<ObjectId>,
    pub library: Vec<ObjectId>,
}

pub fn board(db: &CardDatabase, name: &str, p: PlayerId, seats: u8, spare: usize) -> Board {
    board_with(db, name, p, seats, spare, None)
}

pub fn board_with(
    db: &CardDatabase,
    name: &str,
    p: PlayerId,
    seats: u8,
    spare: usize,
    extra: Option<(PlayerId, &str)>,
) -> Board {
    let mut s = GameScenario::new_n_player(seats, 42);
    if let Some((controller, permanent)) = extra {
        s.add_real_card(controller, permanent, Zone::Battlefield, db);
    }
    let (owner, spell, base) = match name {
        "Horn of Plenty" => (P1, Some("Memnite"), vec![]),
        "Smothering Tithe" => (
            if p == P0 { P1 } else { P0 },
            Some("Reach Through Mists"),
            vec!["Island"],
        ),
        "Dawn of Hope" | "Well of Lost Dreams" | "Markov Purifier" | "Oloro, Ageless Ascetic" => {
            (p, Some("Revitalize"), vec!["Plains", "Plains"])
        }
        _ => (p, None, vec![]),
    };
    s.at_phase(if spell.is_some() {
        Phase::PreCombatMain
    } else {
        Phase::End
    });
    let source = s.add_real_card(owner, name, Zone::Battlefield, db);
    let spell = spell.map(|name| s.add_real_card(p, name, Zone::Hand, db));
    let land = if name == "Rohgahh of Kher Keep" {
        "Mountain"
    } else {
        "Plains"
    };
    let lands = base
        .into_iter()
        .chain(std::iter::repeat_n(land, spare))
        .map(|n| s.add_real_card(p, n, Zone::Battlefield, db))
        .collect();
    if seats == 3 {
        for _ in 0..2 {
            s.add_real_card(
                if p == P1 { PlayerId(2) } else { P1 },
                "Plains",
                Zone::Battlefield,
                db,
            );
        }
    }
    for n in ["Grizzly Bears", "Forest", "Island", "Mountain", "Plains"] {
        s.add_real_card(p, n, Zone::Library, db);
    }
    let mut r = s.build();
    record_plays(&mut r);
    engine::game::rehydrate_game_from_card_db(r.state_mut(), db);
    let names = r.state().objects.values().map(|o| o.name.clone()).collect();
    let subset = CardDatabase::from_json_str(&db.export_subset_json(&names)).unwrap();
    engine::game::install_card_db(r.state_mut(), Arc::new(subset));
    let library: Vec<_> = r.state().library_of(p).iter().copied().collect();
    if let Some(spell) = spell {
        for _ in 0..p.0 {
            pass(&mut r);
        }
        r.cast(spell).commit();
        assert!(r.state().stack.iter().any(|e| e.source_id == spell));
        if name == "Markov Purifier" {
            r.advance_until_stack_empty();
            assert_eq!(r.life(p), 23);
            assert!(r.state().players[p.0 as usize].hand.contains(&library[0]));
            r.advance_to_combat();
            r.declare_attackers(&[]).unwrap();
            r.advance_to_end_step();
        }
    } else {
        let st = r.state_mut();
        st.active_player = P1;
        st.priority_player = P1;
        st.waiting_for = WaitingFor::Priority { player: P1 };
        if name == "Mana Vault" {
            pass(&mut r);
            activate_vault(&mut r, source);
        }
    }
    resolve_trigger(&mut r, source);
    Board {
        r,
        source,
        lands,
        library,
    }
}
