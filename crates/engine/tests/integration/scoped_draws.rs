use crate::support::{
    assert_complete, draw_order, draws, pass_until_prompt, pick_drawer, restore, save,
};
use engine::game::engine::apply;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, CastPaymentMode, SharedDrawCountRules, WaitingFor,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const SKEINS: &str = "Each player draws two cards.";
const NOTION_THIEF: &str = "Flash\nIf an opponent would draw a card except the first one they draw in each of their draw steps, instead that player skips that draw and you draw a card.";
const IMP: &str = "Flying\nWhenever this creature deals combat damage to a creature, destroy that creature.\nDredge 5 (If you would draw a card, you may mill five cards instead. If you do, return this card from your graveyard to your hand.)";

fn board(format: FormatConfig) -> GameScenario {
    let mut s = GameScenario::new_with_format(format, 4, 42);
    s.at_phase(Phase::PreCombatMain);
    for p in [P0, P1, P2, P3] {
        for _ in 0..10 {
            s.add_land_to_library_top(p, "Island");
        }
    }
    s
}

fn skeins(mut s: GameScenario) -> GameRunner {
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Vision Skeins", true, SKEINS)
        .id();
    let mut r = s.build();
    r.cast(spell).commit();
    pass_until_prompt(&mut r);
    r
}

fn concede(r: &mut GameRunner, player_id: PlayerId) -> Vec<PlayerId> {
    draws(
        &apply(r.state_mut(), player_id, GameAction::Concede { player_id })
            .unwrap()
            .events,
    )
}

// CR 805.6a + CR 800.4a: only living drawers remain eligible.
#[test]
fn heroes_order_remaining_drawers_after_departure() {
    for (leaver, a, b) in [(P1, P2, P3), (P2, P1, P3), (P3, P1, P2)] {
        let mut r = skeins(board(FormatConfig::archenemy()));
        draw_order(&r, P1, &[P1, P2, P3]);
        assert_eq!(r.state().players[0].hand.len(), 2);
        assert!(concede(&mut r, leaver).is_empty());
        draw_order(&r, a, &[a, b]);
        assert!(apply(r.state_mut(), a, pick_drawer(leaver)).is_err());
        assert_eq!(draws(&r.act(pick_drawer(b)).unwrap().events), [b, b, a, a]);
        assert_complete(r.state());
    }
    let mut r = skeins(board(FormatConfig::archenemy()));
    assert_eq!(draws(&r.act(pick_drawer(P1)).unwrap().events), [P1, P1]);
    draw_order(&r, P1, &[P2, P3]);
    assert!(apply(r.state_mut(), P1, pick_drawer(P1)).is_err());
    let mut chosen = GameRunner::from_state(r.state().clone());
    assert_eq!(
        draws(&chosen.act(pick_drawer(P3)).unwrap().events),
        [P3, P3, P2, P2]
    );
    assert_complete(chosen.state());
    assert!(concede(&mut r, P1).is_empty());
    draw_order(&r, P2, &[P2, P3]);
    assert_eq!(concede(&mut r, P2), [P3, P3]);
    assert_complete(r.state());
}

// CR 810.8b + CR 104.1: no draw after the game ends.
#[test]
fn conceding_team_ends_the_game_before_drawing() {
    let mut r = skeins(board(FormatConfig::two_headed_giant()));
    draw_order(&r, P0, &[P0, P1]);
    assert!(concede(&mut r, P1).is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::GameOver { .. }));
}

// CR 121.6b + CR 800.4a: a queued player can leave during dredge.
#[test]
fn departure_during_a_replacement_skips_the_bound_drawer() {
    let mut s = board(FormatConfig::archenemy());
    s.add_creature_to_graveyard(P3, "Stinkweed Imp", 1, 2)
        .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP);
    let mut r = skeins(s);
    r.act(pick_drawer(P3)).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P3, .. }
    ));
    assert!(concede(&mut r, P1).is_empty());
    assert_eq!(
        draws(
            &r.act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events
        ),
        [P3, P2, P2]
    );
    assert!(!r.state().players[1].drew_from_empty_library);
    assert_complete(r.state());
}

#[test]
fn old_parked_draws_without_team_markers_finish_in_seat_order() {
    let mut s = board(FormatConfig::archenemy());
    s.add_creature_to_graveyard(P0, "Stinkweed Imp", 1, 2)
        .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP);
    let r = skeins(s);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    let saved = save(&r);
    let mut current = GameRunner::from_state(restore(&saved).unwrap());
    let accept = GameAction::ChooseReplacement { index: 0 };
    current.act(accept.clone()).unwrap();
    draw_order(&current, P1, &[P1, P2, P3]);
    let json = saved.to_string();
    let old = json.replace(
        "\"table_quality_choice_team\":[1,2,3]",
        "\"table_quality_choice_team\":[]",
    );
    assert_ne!(json, old);
    let mut legacy = GameRunner::from_state(restore(&serde_json::from_str(&old).unwrap()).unwrap());
    assert_eq!(
        draws(&legacy.act(accept).unwrap().events),
        [P0, P1, P1, P2, P2, P3, P3]
    );
    assert_complete(legacy.state());
}

const TALES: &str = "Each player with fewer cards in hand than the player with the most cards in hand draws cards equal to the difference.\nForetell {1}{U} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";

fn tales(mut s: GameScenario, rules: SharedDrawCountRules) -> GameRunner {
    for p in [P0, P1, P1, P1, P2, P2, P3, P3, P3] {
        s.add_land_to_hand(p, "Forest");
    }
    s.add_creature_from_oracle(P2, "Notion Thief", 3, 1, NOTION_THIEF);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Tales of the Ancestors", false, TALES)
        .id();
    let mut r = s.build();
    assert_eq!(
        r.state().shared_draw_count_rules,
        SharedDrawCountRules::SettledFirst
    );
    r.state_mut().shared_draw_count_rules = rules;
    r.cast(spell).commit();
    assert_eq!(
        [0, 1, 2, 3].map(|i| r.state().players[i].hand.len()),
        [1, 3, 2, 3]
    );
    pass_until_prompt(&mut r);
    r
}

#[test]
fn tales_keeps_the_thiefs_own_draw_without_an_order_choice() {
    let hands = [
        FormatConfig::two_headed_giant(),
        FormatConfig::free_for_all(),
    ]
    .map(|format| {
        let r = tales(board(format), SharedDrawCountRules::SettledFirst);
        assert_complete(r.state());
        [0, 1, 2, 3].map(|i| r.state().players[i].hand.len())
    });
    assert_eq!(hands, [[1, 3, 5, 3]; 2]);
}

#[test]
fn tales_restores_settled_and_legacy_draws_after_dredge() {
    use SharedDrawCountRules::{ReadAsEachPlayerDraws, SettledFirst};
    for (rules, expected) in [(SettledFirst, 5), (ReadAsEachPlayerDraws, 7)] {
        let mut s = board(FormatConfig::free_for_all());
        s.add_creature_to_graveyard(P2, "Stinkweed Imp", 1, 2)
            .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP);
        let r = tales(s, rules);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P2, .. }
        ));
        let mut r = GameRunner::from_state(restore(&save(&r)).unwrap());
        assert_eq!(r.state().shared_draw_count_rules, SettledFirst);
        r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
        assert_complete(r.state());
        assert_eq!(r.state().players[2].hand.len(), expected);
    }
}

// CR 608.2h: what Notion Thief takes from P0 doesn't raise the other differences.
#[test]
fn tales_settles_every_difference_before_the_first_draw() {
    let mut s = board(FormatConfig::two_headed_giant());
    for p in [P0, P2, P2, P2, P3, P3, P3] {
        s.add_land_to_hand(p, "Forest");
    }
    s.add_creature_from_oracle(P2, "Notion Thief", 3, 1, NOTION_THIEF);
    let id = s
        .add_spell_to_hand_from_oracle(P0, "Tales of the Ancestors", false, TALES)
        .id();
    let mut r = s.build();
    r.cast(id).commit();
    pass_until_prompt(&mut r);
    draw_order(&r, P0, &[P0, P1]);
    // P0 is two cards short, P1 three.
    assert_eq!(draws(&r.act(pick_drawer(P0)).unwrap().events), [P2; 5]);
    assert_complete(r.state());
}

// CR 608.2i: each seat uses the completed results of the earlier instruction.
#[test]
fn dynamic_draw_counts_use_each_seats_contribution() {
    const INPUT: [usize; 4] = [1, 3, 2, 0];
    for (name, text, graveyard, expected) in [
        ("Windfall", "Each player discards their hand, then draws cards equal to the greatest number of cards a player discarded this way.", false, [3; 4]),
        ("Dark Deal", "Each player discards all the cards in their hand, then draws that many cards minus one.", false, [0, 2, 1, 0]),
        ("Winds of Change", "Each player shuffles the cards from their hand into their library, then draws that many cards.", false, INPUT),
        ("Nature's Resurgence", "Each player draws a card for each creature card in their graveyard.", true, INPUT),
    ] {
        for format in [FormatConfig::two_headed_giant(), FormatConfig::free_for_all()] {
            let teams = format.topology().has_shared_team_turns();
            let mut s = board(format);
            for (p, n) in [P0, P1, P2, P3].into_iter().zip(INPUT) {
                for _ in 0..n {
                    if graveyard {
                        s.add_creature_to_graveyard(p, "Grizzly Bears", 2, 2);
                    } else {
                        s.add_land_to_hand(p, "Forest");
                    }
                }
            }
            let id = s.add_spell_to_hand_from_oracle(P0, name, false, text).id();
            let mut r = s.build();
            r.cast(id).commit();
            pass_until_prompt(&mut r);
            if teams {
                order_team_draws(&mut r, expected);
            }
            assert_complete(r.state());
            let seats = [0, 1, 2, 3].map(|i| &r.state().players[i]);
            assert_eq!(seats.map(|p| p.hand.len()), expected, "{name}");
            assert_eq!(seats.map(|p| p.cards_drawn_this_turn as usize), expected, "{name}");
        }
    }
}

#[test]
fn cut_a_deal_keeps_the_whole_clause_drawer_count() {
    const TEXT: &str = "Each opponent draws a card, then you draw a card for each opponent who drew a card this way.";
    let mut s = board(FormatConfig::two_headed_giant());
    let id = s
        .add_spell_to_hand_from_oracle(P0, "Cut a Deal", false, TEXT)
        .id();
    let mut r = s.build();
    r.cast(id).commit();
    r.pass_holding_team().unwrap();
    assert_eq!(draws(&r.pass_holding_team().unwrap()), [P2, P3, P0, P0]);
    assert_complete(r.state());
}

// CR 614.6: replacements change delivery after the team's choice.
#[test]
fn notion_thief_redirects_the_ordered_opponents_draws() {
    let mut s = board(FormatConfig::two_headed_giant());
    s.add_creature_from_oracle(P0, "Notion Thief", 3, 1, NOTION_THIEF);
    let mut r = skeins(s);
    draw_order(&r, P0, &[P0, P1]);
    r.act(pick_drawer(P1)).unwrap();
    draw_order(&r, P2, &[P2, P3]);
    assert_eq!(draws(&r.act(pick_drawer(P3)).unwrap().events), [P0; 4]);
    assert_complete(r.state());
}

// CR 117.4 + CR 603.3: no priority or draw triggers between teams.
#[test]
fn auto_pass_stops_at_each_team_before_triggers_and_the_next_spell() {
    const TEXT: &str =
        "Whenever an opponent draws a card, this enchantment deals 1 damage to that player.";
    for seat in [P0, P1] {
        let mut s = board(FormatConfig::two_headed_giant());
        let dreams = s
            .add_enchantment_from_oracle(P2, "Underworld Dreams", TEXT)
            .id();
        let lower = s
            .add_spell_to_hand_from_oracle(P0, "Divination", false, "Draw two cards.")
            .id();
        let top = s
            .add_spell_to_hand_from_oracle(P0, "Vision Skeins", true, SKEINS)
            .id();
        let mut r = s.build();
        r.cast(lower).commit();
        r.cast(top).commit();
        apply(
            r.state_mut(),
            seat,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilStackEmpty,
            },
        )
        .unwrap();
        pass_until_prompt(&mut r);
        draw_order(&r, P0, &[P0, P1]);
        r.act(pick_drawer(P1)).unwrap();
        draw_order(&r, P2, &[P2, P3]);
        assert!(!r.state().stack.iter().any(|e| e.source_id == dreams));
        assert_eq!(r.state().objects[&lower].zone, Zone::Stack);
        r.act(pick_drawer(P2)).unwrap();
        assert_eq!(r.state().objects[&lower].zone, Zone::Stack);
        assert!(
            matches!(r.state().waiting_for, WaitingFor::OrderTriggers { .. })
                || r.state().stack.iter().any(|e| e.source_id == dreams)
        );
    }
}

fn mog(mut s: GameScenario, seats: [PlayerId; 2], creatures: usize) -> GameRunner {
    const TEXT: &str = "Lifelink\nDance — At the beginning of your end step, each player may discard a card. Each player who discarded a card this way draws a card. If a creature card was discarded this way, you create a 1/2 white Moogle creature token with lifelink. Then if a noncreature card was discarded this way, put a +1/+1 counter on each Moogle you control.";
    s.at_phase(Phase::PostCombatMain);
    s.add_creature_from_oracle(P0, "Mog, Moogle Warrior", 1, 2, TEXT);
    let cards = seats.map(|p| {
        if seats[2 - creatures..].contains(&p) {
            s.add_creature_to_hand(p, "Grizzly Bears", 2, 2).id()
        } else {
            s.add_creature_to_library_top(p, "Grizzly Bears", 2, 2);
            s.add_land_to_hand(p, "Forest").id()
        }
    });
    let mut r = s.build();
    r.advance_to_end_step();
    pass_until_prompt(&mut r);
    assert!(
        matches!(&r.state().waiting_for, WaitingFor::NamedChoice { player, options, purpose:None,.. } if *player == seats[0] && *options == seats.map(|p|p.0.to_string()).to_vec())
    );
    r.act(pick_drawer(seats[0])).unwrap();
    for (seat, card) in seats.into_iter().zip(cards) {
        assert!(
            matches!(r.state().waiting_for, WaitingFor::DiscardChoice {player,..} if player == seat)
        );
        r.act(GameAction::SelectCards { cards: vec![card] })
            .unwrap();
    }
    r
}

fn assert_moogles(r: &GameRunner, counters: &[u32]) {
    assert_complete(r.state());
    let tokens: Vec<_> = r
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield)
        .map(|o| {
            o.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(tokens, counters);
}

// CR 121.2d + CR 608.2c: neither draw changes what was discarded.
#[test]
fn mog_keeps_the_creature_and_noncreature_discards() {
    for (creatures, counters) in [(1, &[1][..]), (0, &[]), (2, &[0])] {
        for (first, second) in [(P0, P1), (P1, P0)] {
            let mut r = mog(board(FormatConfig::two_headed_giant()), [P0, P1], creatures);
            draw_order(&r, P0, &[P0, P1]);
            assert_eq!(
                draws(&r.act(pick_drawer(first)).unwrap().events),
                [first, second]
            );
            assert_moogles(&r, counters);
        }
    }
}

// CR 701.9c: the Forest put on the library unseen isn't a noncreature card for Mog.
#[test]
fn mog_orders_draws_after_a_discard_replacement() {
    let mut s = board(FormatConfig::two_headed_giant());
    s.add_artifact_from_oracle(P0,"Library of Leng","You have no maximum hand size.\nIf an effect causes you to discard a card, discard it, but you may put it on top of your library instead of into your graveyard.");
    let mut r = mog(s, [P0, P1], 1);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    r.act(GameAction::ChooseReplacement { index: 0 }).unwrap();
    draw_order(&r, P0, &[P0, P1]);
    assert_eq!(draws(&r.act(pick_drawer(P1)).unwrap().events), [P1, P0]);
    let hand = &r.state().players[0].hand;
    assert!(hand.iter().any(|id| r.state().objects[id].name == "Forest"));
    assert_moogles(&r, &[0]);
}

#[test]
fn mog_keeps_both_discards_when_a_hero_leaves() {
    let mut r = mog(board(FormatConfig::archenemy()), [P1, P2], 1);
    draw_order(&r, P1, &[P1, P2]);
    assert_eq!(concede(&mut r, P1), [P2]);
    assert_moogles(&r, &[1]);
}

fn order_team_draws(r: &mut GameRunner, counts: [usize; 4]) {
    for (a, b) in [(P0, P1), (P2, P3)] {
        let [first, second] = [b, a].map(|p| counts[p.0 as usize]);
        if first == 0 || second == 0 {
            continue;
        }
        draw_order(r, a, &[a, b]);
        let events = r.act(pick_drawer(b)).unwrap().events;
        assert!(draws(&events).starts_with(&[vec![b; first], vec![a; second]].concat()));
    }
}

// CR 608.2i: the creature that P1's dredge mills instead of drawing was still revealed.
#[test]
fn parley_counts_the_nonlands_revealed_before_both_teams_draw() {
    const TEXT: &str = "Vigilance\nParley — At the beginning of combat on your turn, each player reveals the top card of their library, then draws a card. For each nonland card revealed this way, put a +1/+1 counter on Ambassador K'Ehleyr.";
    let mut s = board(FormatConfig::two_headed_giant());
    let source = s
        .add_creature_from_oracle(P0, "Ambassador K'Ehleyr", 2, 2, TEXT)
        .id();
    for player in [P0, P1, P3] {
        s.add_creature_to_library_top(player, "Grizzly Bears", 2, 2);
    }
    s.add_creature_to_graveyard(P1, "Stinkweed Imp", 1, 2)
        .from_oracle_text_with_keywords(&["Flying", "Dredge"], IMP);
    let mut r = s.build();
    r.advance_to_phase(Phase::BeginCombat);
    pass_until_prompt(&mut r);
    draw_order(&r, P0, &[P0, P1]);
    let revealed = r.state().chain_tracked_set_id.expect("revealed cards");
    r.act(pick_drawer(P1)).unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    assert_eq!(r.state().chain_tracked_set_id, Some(revealed));
    assert_eq!(
        draws(
            &r.act(GameAction::ChooseReplacement { index: 0 })
                .unwrap()
                .events
        ),
        [P0]
    );
    draw_order(&r, P2, &[P2, P3]);
    assert_eq!(r.state().chain_tracked_set_id, Some(revealed));
    assert_eq!(draws(&r.act(pick_drawer(P3)).unwrap().events), [P3, P2]);
    assert_complete(r.state());
    assert_eq!(
        r.state().objects[&source]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&3)
    );
}

#[test]
fn memory_jar_returns_only_the_exiled_hands() {
    const TEXT: &str = "{T}, Sacrifice this artifact: Each player exiles all cards from their hand face down and draws seven cards. At the beginning of the next end step, each player discards their hand and returns to their hand each card they exiled this way.";
    for holders in [&[P0, P1, P2, P3][..], &[]] {
        let mut s = board(FormatConfig::two_headed_giant());
        s.at_phase(Phase::PostCombatMain);
        let jar = s.add_artifact_from_oracle(P0, "Memory Jar", TEXT).id();
        let originals: Vec<_> = holders
            .iter()
            .map(|p| s.add_land_to_hand(*p, "Forest").id())
            .collect();
        let mut r = s.build();
        r.act(GameAction::ActivateAbility {
            source_id: jar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        pass_until_prompt(&mut r);
        order_team_draws(&mut r, [7; 4]);
        assert_complete(r.state());
        let drawn = r
            .state()
            .players
            .iter()
            .flat_map(|p| p.hand.iter().copied())
            .collect::<Vec<_>>();
        assert!(originals
            .iter()
            .all(|id| r.state().objects[id].zone == Zone::Exile));
        r.advance_to_end_step();
        pass_until_prompt(&mut r);
        assert_complete(r.state());
        let hands = r
            .state()
            .players
            .iter()
            .flat_map(|p| p.hand.iter().copied());
        assert!(hands.eq(originals));
        assert!(drawn
            .iter()
            .all(|id| r.state().objects[id].zone == Zone::Graveyard));
    }
}

// CR 608.2c: the following draw counts cards across the entire instruction.
#[test]
fn brotherhood_draw_count_stays_on_the_synchronous_path() {
    const TEXT: &str = "As this enchantment enters, choose Brotherhood or Enclave.\n• Brotherhood — At the beginning of your upkeep, each opponent draws a card. You draw a card for each card drawn this way.\n• Enclave — Whenever a player attacks you with one or more creatures, that player gets twice that many rad counters.";
    use engine::types::ability::ChosenAttribute;
    let mut s = board(FormatConfig::two_headed_giant());
    s.at_phase(Phase::Untap);
    let source = s
        .add_enchantment_from_oracle(P0, "Struggle for Project Purity", TEXT)
        .id();
    let mut r = s.build();
    r.state_mut()
        .objects
        .get_mut(&source)
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::Label("Brotherhood".into()));
    r.advance_to_upkeep();
    assert_eq!(r.state().stack.len(), 1);
    r.pass_holding_team().unwrap();
    // P0's own count reads only the last draw, which the misparse census already lists.
    assert_eq!(draws(&r.pass_holding_team().unwrap())[..2], [P2, P3]);
    assert_complete(r.state());
}
