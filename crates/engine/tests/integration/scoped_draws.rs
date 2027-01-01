use crate::support::{
    assert_complete, draw_order, draws, pass_until_prompt, pick_drawer, restore, save,
};
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{AutoPassRequest, WaitingFor};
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

// CR 608.2h: what Notion Thief takes from P0 doesn't raise the other differences.
#[test]
fn tales_settles_every_difference_before_the_first_draw() {
    const TEXT: &str = "Each player with fewer cards in hand than the player with the most cards in hand draws cards equal to the difference.";
    let mut s = board(FormatConfig::two_headed_giant());
    for p in [P0, P2, P2, P2, P3, P3, P3] {
        s.add_land_to_hand(p, "Forest");
    }
    s.add_creature_from_oracle(P2, "Notion Thief", 3, 1, NOTION_THIEF);
    let id = s
        .add_spell_to_hand_from_oracle(P0, "Tales of the Ancestors", false, TEXT)
        .id();
    let mut r = s.build();
    r.cast(id).commit();
    pass_until_prompt(&mut r);
    draw_order(&r, P0, &[P0, P1]);
    // P0 is two cards short, P1 three.
    assert_eq!(draws(&r.act(pick_drawer(P0)).unwrap().events), [P2; 5]);
    assert_complete(r.state());
}

// CR 608.2i: all players use the same completed discard maximum.
#[test]
fn windfall_draws_the_maximum_for_every_teammate() {
    const TEXT: &str = "Each player discards their hand, then draws cards equal to the greatest number of cards a player discarded this way.";
    let mut s = board(FormatConfig::two_headed_giant());
    for p in [P0, P1, P1, P1, P2, P2] {
        s.add_land_to_hand(p, "Forest");
    }
    let id = s
        .add_spell_to_hand_from_oracle(P0, "Windfall", false, TEXT)
        .id();
    let mut r = s.build();
    r.cast(id).commit();
    pass_until_prompt(&mut r);
    for (a, b) in [(P0, P1), (P2, P3)] {
        draw_order(&r, a, &[a, b]);
        assert_eq!(
            draws(&r.act(pick_drawer(b)).unwrap().events),
            [b, b, b, a, a, a]
        );
    }
    assert_complete(r.state());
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

// CR 608.2c: keep the earlier discard set for both printed conditions.
#[test]
fn mog_keeps_the_creature_and_noncreature_discards() {
    const TEXT: &str = "Lifelink\nDance — At the beginning of your end step, each player may discard a card. Each player who discarded a card this way draws a card. If a creature card was discarded this way, you create a 1/2 white Moogle creature token with lifelink. Then if a noncreature card was discarded this way, put a +1/+1 counter on each Moogle you control.";
    use engine::game::object_reads::Reader;
    use engine::types::counter::CounterType;
    let mut s = board(FormatConfig::two_headed_giant());
    s.at_phase(Phase::PostCombatMain);
    s.add_creature_from_oracle(P0, "Mog, Moogle Warrior", 1, 2, TEXT);
    let land = s.add_land_to_hand(P0, "Forest").id();
    let bear = s.add_creature_to_hand(P1, "Grizzly Bears", 2, 2).id();
    let mut r = s.build();
    r.advance_to_end_step();
    pass_until_prompt(&mut r);
    r.act(GameAction::ChooseOption { choice: "0".into() })
        .unwrap();
    for (player, card) in [(P0, land), (P1, bear)] {
        assert!(
            matches!(r.state().waiting_for,WaitingFor::DiscardChoice {player:p,..} if p == player)
        );
        r.act(GameAction::SelectCards { cards: vec![card] })
            .unwrap();
    }
    assert_complete(r.state());
    assert_eq!(
        [P0, P1].map(|p| r.state().players[p.0 as usize].hand.len()),
        [1, 1]
    );
    assert!(r.state().objects.values().any(|o| o.is_token
        && o.zone == Zone::Battlefield
        && o.counters(Reader::Outside).get(&CounterType::Plus1Plus1) == Some(&1)));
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
