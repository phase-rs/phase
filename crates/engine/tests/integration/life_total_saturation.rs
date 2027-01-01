//! Life readers stay total when a life total sits near an `i32` limit
//! (issue #10416). Each board seeds the totals and drives a printed card
//! through the production pipeline, so the reader is reached the way a game
//! reaches it.
//!
//! A life total stops at the `i32` limit a gain or loss moves it toward. That
//! is an engine storage limit (`arithmetic::saturating_life_total`), not a
//! rule. A life total may be negative (CR 107.1b). The `LifeChanged` event and
//! the per-turn gained/lost counters report the rules amount (CR 119.3), even
//! when the stored total moved less; the event's `i32` field clamps an amount
//! past `i32::MAX` to `i32::MAX` for a gain and `-i32::MAX` for a loss, and a
//! "that much" reader of it sees the clamp. Set and exchange land exactly
//! across the whole range, and a change to a shared life total, a Two-Headed
//! Giant team's (CR 810.4) or the Archenemy Commander heroes' (CR 904.13b), is
//! applied to that total (CR 810.9), which stops at the same `i32` limit.
//! Energy and player counters keep refusing a total past `u32::MAX`.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::players::{displayed_life_total, team_life_total};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::{DebugAction, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActionDisposition, ActionResult, CastPaymentMode, GameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::log::{GameLogEntry, LogCategory, LogSegment};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::resolved_commands::{
    ResolvedPlayerEdit, ResolvedPlayerEditReplayInvariantError, ResolvedRulesCommand,
};
use engine::types::zones::Zone;
use engine::types::PayCostKind;

const SERRA_ASCENDANT: &str = "Lifelink (Damage dealt by this creature also causes you to gain that much life.)\nAs long as you have 30 or more life, this creature gets +5/+5 and has flying.";

/// Builds a Two-Headed Giant game whose team A fields are `fields`, with
/// Serra Ascendant under P0, and has the active player pass priority. Returns
/// the Ascendant's power, toughness and whether it has flying, and team A's
/// total as each member reads it.
fn serra_ascendant_after_a_pass(
    fields: (i32, i32),
) -> ((Option<i32>, Option<i32>, bool), [i32; 2]) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, fields.0).with_life(P1, fields.1);
    let ascendant = scenario
        .add_creature_from_oracle(P0, "Serra Ascendant", 1, 1, SERRA_ASCENDANT)
        .id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("the active player passes priority");
    let state = runner.state();
    assert_eq!(
        (state.players[0].life, state.players[1].life),
        fields,
        "reading the team total stores nothing"
    );
    let object = &state.objects[&ascendant];
    (
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside),
            object.has_keyword(&Keyword::Flying),
        ),
        [team_life_total(state, P0), team_life_total(state, P1)],
    )
}

/// CR 810.4 + CR 810.9a: Serra Ascendant ("As long as you have 30 or more
/// life, this creature gets +5/+5 and has flying.") reads its controller's
/// team's shared total in Two-Headed Giant. Fields of `i32::MAX` and 15 sum to
/// 2,147,483,662, which is 30 or more; the team reading saturates at
/// `i32::MAX` instead of overflowing, for both members.
#[test]
fn serra_ascendant_reads_a_two_headed_giant_total_past_i32_max() {
    // Controls: a team at 25 has no bonus; a team at 30 has it.
    assert_eq!(
        serra_ascendant_after_a_pass((10, 15)),
        ((Some(1), Some(1), false), [25, 25])
    );
    assert_eq!(
        serra_ascendant_after_a_pass((15, 15)),
        ((Some(6), Some(6), true), [30, 30])
    );

    assert_eq!(
        serra_ascendant_after_a_pass((i32::MAX, 15)),
        ((Some(6), Some(6), true), [i32::MAX, i32::MAX])
    );
}

/// Luminescent Rain's verbatim Oracle text (not a member of the test fixture).
const LUMINESCENT_RAIN: &str =
    "Choose a creature type. You gain 2 life for each permanent you control of that type.";

/// Beacon of Immortality's verbatim Oracle text (not a member of the test
/// fixture).
const BEACON_OF_IMMORTALITY: &str = "Double target player's life total. Shuffle Beacon of \
                                     Immortality into its owner's library.";

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(color, ObjectId(9_999), false, Vec::new())
}

fn mana_pool(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count).map(|_| mana(color)).collect()
}

/// Every `LifeChanged` as `(player, amount, new total)`, in order.
fn life_changes(events: &[GameEvent]) -> Vec<(PlayerId, i32, Option<i32>)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                new_total,
                ..
            } => Some((*player_id, *amount, new_total.total())),
            _ => None,
        })
        .collect()
}

fn is_priority(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. })
}

/// A four-player Two-Headed Giant game (P0 and P1 share a life total, as do
/// P2 and P3) in P0's precombat main phase.
fn two_headed_giant() -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Exsanguinate: "Each opponent loses X life. You gain life equal to the life lost this way."
/// CR 810.9 + CR 810.9a: individual losses carry intermediate pool readings.
#[test]
fn exsanguinate_reports_each_loss_before_the_combined_gain_and_restores_its_denominators() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = two_headed_giant();
    let spell = scenario.add_real_card(P0, "Exsanguinate", Zone::Hand, db);
    let own_secret = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let opposing_secret = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Black, 4));
    let mut runner = scenario.build();
    runner.cast(spell).x(2).commit();
    let result = resolve_committed_spell(&mut runner, spell);
    assert_eq!(
        life_changes(&result.events),
        [(P2, -2, Some(28)), (P3, -2, Some(26)), (P0, 4, Some(34))]
    );
    let saved = serde_json::to_vec(&engine::types::game_state::PersistedGameState::capture(
        runner.state().clone(),
    ))
    .unwrap();
    let restored = serde_json::from_slice::<engine::types::game_state::PersistedGameState>(&saved)
        .unwrap()
        .into_game_state()
        .unwrap();
    for state in [runner.state(), &restored] {
        for viewer in [Some(P0), Some(P1), Some(P2), Some(P3), None] {
            let wire = serde_json::to_value(engine::game::derived_views::ClientGameStateRef::wrap(
                state, viewer,
            ))
            .unwrap();
            assert_eq!(
                wire["derived"]["shared_life"],
                serde_json::json!([
                    {"current":34,"starting":30,"members":[0,1]},
                    {"current":26,"starting":30,"members":[2,3]},
                ])
            );
            for (card, owner, name) in [
                (own_secret, P0, "Giant Growth"),
                (opposing_secret, P2, "Lightning Bolt"),
            ] {
                let shown =
                    wire["state"]["objects"][card.0.to_string()]["name"].as_str() == Some(name);
                if viewer == Some(owner) {
                    assert!(shown, "the owner's private card is visible");
                } else if viewer.is_none_or(|seat| seat.0 / 2 != owner.0 / 2) {
                    assert!(!shown, "opponents and spectators cannot read the card");
                }
            }
        }
    }
    assert_life_and_damage_rows(
        &result,
        &[
            life_row(P2, -2, total_tail(None, 28)),
            life_row(P3, -2, total_tail(None, 26)),
            life_row(P0, 4, total_tail(None, 34)),
        ],
    );
}

/// CR 810.9 + CR 904.13b: the heroes share a pool; the archenemy does not.
#[test]
fn exsanguinate_logs_shared_hero_totals_and_an_individual_archenemy_arrow() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy_commander(), 3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .with_life(P0, 60)
        .with_life(P1, 30)
        .with_life(P2, 30);
    let spell = scenario.add_real_card(P0, "Exsanguinate", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Black, 4));
    let mut runner = scenario.build();
    assert_eq!(
        [P1, P2].map(|seat| displayed_life_total(runner.state(), seat)),
        [Some(60), Some(60)]
    );

    runner.cast(spell).x(2).commit();
    let result = resolve_committed_spell(&mut runner, spell);

    assert_eq!(
        life_changes(&result.events),
        [(P1, -2, Some(58)), (P2, -2, Some(56)), (P0, 4, Some(64))]
    );
    assert_eq!(
        [P1, P2, P0].map(|seat| displayed_life_total(runner.state(), seat)),
        [Some(56), Some(56), Some(64)]
    );
    assert_life_and_damage_rows(
        &result,
        &[
            life_row(P1, -2, total_tail(None, 58)),
            life_row(P2, -2, total_tail(None, 56)),
            life_row(P0, 4, total_tail(Some(60), 64)),
        ],
    );
}

fn duel_exsanguinate(p0_start: i32, p1_start: i32, x: u32) -> (GameRunner, ActionResult) {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, p0_start).with_life(P1, p1_start);
    if p1_start < 0 {
        scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    }
    let spell = scenario.add_real_card(P0, "Exsanguinate", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Black, x as usize + 2));
    let mut runner = scenario.build();
    runner.cast(spell).x(x).commit();
    let result = resolve_committed_spell(&mut runner, spell);
    (runner, result)
}

fn assert_exsanguinate_arrows(p1_start: i32, p1_end: i32) {
    let (runner, result) = duel_exsanguinate(20, p1_start, 3);
    assert_eq!(
        life_changes(&result.events),
        [(P1, -3, Some(p1_end)), (P0, 3, Some(23))]
    );
    assert_eq!([runner.life(P1), runner.life(P0)], [p1_end, 23]);
    assert_life_and_damage_rows(
        &result,
        &[
            life_row(P1, -3, total_tail(Some(p1_start), p1_end)),
            life_row(P0, 3, total_tail(Some(20), 23)),
        ],
    );
}

#[test]
fn exsanguinate_logs_ordinary_loss_and_gain_arrows() {
    assert_exsanguinate_arrows(34, 31);
}

#[test]
fn exsanguinate_logs_an_arrow_with_a_capped_old_total() {
    assert_exsanguinate_arrows(i32::MAX, i32::MAX - 3);
}

#[test]
fn exsanguinate_logs_only_the_destinations_at_both_storage_caps() {
    let (runner, result) = duel_exsanguinate(i32::MAX - 1, i32::MIN + 1, 2);
    assert_eq!(
        life_changes(&result.events),
        [(P1, -2, Some(i32::MIN)), (P0, 2, Some(i32::MAX))]
    );
    assert_eq!([runner.life(P1), runner.life(P0)], [i32::MIN, i32::MAX]);
    // CR 101.2 + CR 704.5a: Platinum Angel prevents the game loss, not the life loss.
    assert!(runner
        .state()
        .players
        .iter()
        .all(|seat| !seat.is_eliminated));
    assert_life_and_damage_rows(
        &result,
        &[
            life_row(P1, -2, total_tail(None, i32::MIN)),
            life_row(P0, 2, total_tail(None, i32::MAX)),
        ],
    );
}

/// Elenda: "As long as your life total is greater than your starting life total,
/// Elenda gets +1/+1 and has menace. Elenda gets an additional +5/+5 as long as
/// your life total is at least 10 greater than your starting life total."
/// Ajani's Welcome: "Whenever a creature you control enters, you gain 1 life."
/// CR 810.9a: the survivor compares the effective pooled baseline.
#[test]
fn elenda_uses_the_horde_survivors_dealt_total_for_her_first_threshold() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let config =
        FormatConfig::horde(engine::types::format::ChallengeDeck::CybermanHorde.default_ruleset());
    let mut scenario = GameScenario::new_with_format(config, 4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Swamp"; 10]);
    let elenda = scenario.add_real_card(P1, "Elenda, Saint of Dusk", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Ajani's Welcome", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P1, "Llanowar Elves", Zone::Hand, db);
    scenario.with_mana_pool(P1, mana_pool(ManaType::Green, 1));
    let mut runner = scenario.build();
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&elenda].power(Reader::Outside),
        Some(4)
    );
    assert_eq!(runner.state().starting_life_total(P1), 70);
    let outcome = runner.cast(elves).resolve();
    assert_eq!(life_changes(outcome.events()), [(P1, 1, Some(71))]);
    assert_eq!(
        runner.state().objects[&elenda].power(Reader::Outside),
        Some(5)
    );
    assert!(runner.state().objects[&elenda]
        .keywords
        .contains(&Keyword::Menace));
    let views = engine::game::derived_views::derive_views(runner.state(), None);
    assert_eq!(
        (views.shared_life[0].current, views.shared_life[0].starting),
        (71, 70)
    );
    assert!(runner.state().stack.is_empty() && is_priority(runner.state()));
    assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
}

/// Angel of Grace: "{4}{W}{W}, Exile this card from your graveyard: Your life total becomes 10."
/// Rhox Faithmender: "If you would gain life, you gain twice that much life instead."
/// CR 119.5 + CR 119.10 + CR 810.9c: publish the settled replacement result,
/// while only the actor gains life and triggers its own Pridemate.
#[test]
fn angel_shared_readback_uses_the_actors_replaced_gain_not_the_nominal_target() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    for (faithmender_owner, gained, total) in [(P0, 14, 17), (P1, 7, 10)] {
        let mut scenario = two_headed_giant();
        scenario.with_life(P0, 3).with_life(P1, 0);
        let angel = scenario.add_real_card(P0, "Angel of Grace", Zone::Graveyard, db);
        scenario.add_real_card(faithmender_owner, "Rhox Faithmender", Zone::Battlefield, db);
        let ours = scenario.add_real_card(P0, "Ajani's Pridemate", Zone::Battlefield, db);
        let theirs = scenario.add_real_card(P1, "Ajani's Pridemate", Zone::Battlefield, db);
        scenario.with_mana_pool(P0, mana_pool(ManaType::White, 6));
        let mut runner = scenario.build();
        let outcome = runner.activate(angel, 0).resolve();
        assert_eq!(life_changes(outcome.events()), [(P0, gained, Some(total))]);
        assert_eq!(team_life_total(runner.state(), P0), total);
        assert_eq!(runner.state().starting_life_total(P0), 30);
        assert_eq!(
            runner.state().players[0].life_gained_this_turn,
            gained as u32
        );
        assert_eq!(runner.state().players[1].life_gained_this_turn, 0);
        assert_eq!(
            runner.state().objects[&ours]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&1)
        );
        assert_eq!(
            runner.state().objects[&theirs]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            None
        );
        assert_eq!(runner.state().objects[&angel].zone, Zone::Exile);
        assert!(runner.state().stack.is_empty() && is_priority(runner.state()));
    }
}

/// The `(P0, P1)` stored life fields.
fn team_a_fields(state: &GameState) -> (i32, i32) {
    (state.players[0].life, state.players[1].life)
}

/// The exact sum of `members`' stored life fields: a shared life total
/// (CR 810.9a) without the `i32` saturation `team_life_total` applies.
fn fields_sum(state: &GameState, members: &[PlayerId]) -> i64 {
    members
        .iter()
        .map(|member| i64::from(state.players[usize::from(member.0)].life))
        .sum()
}

/// The game is over with `winner` winning.
fn won_by(state: &GameState, winner: PlayerId) -> bool {
    matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(w) } if w == winner)
}

/// The issue's board: Ouroboroid ("At the beginning of combat on your turn,
/// put X +1/+1 counters on each creature you control, where X is this
/// creature's power.") doubles its own power each combat, which is how a long
/// game reaches the power cap. Dazzling Reflection ("You gain life equal to
/// target creature's power. The next time that creature would deal damage this
/// turn, prevent that damage.") on it then gains `i32::MAX` life: the total
/// lands on `i32::MAX`, the gain reports the rules amount, and the rest of the
/// spell resolves. The control at power 100 is unchanged.
#[test]
fn ouroboroid_at_the_power_cap_resolves_dazzling_reflection_at_the_life_cap() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    // (+1/+1 counters, power, life after, gained after)
    let rows: [(u32, i32, i32, u32); 2] = [
        (u32::MAX, i32::MAX, i32::MAX, i32::MAX.unsigned_abs()),
        (99, 100, 120, 100),
    ];
    for (counters, power, life_after, gained_after) in rows {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let ouroboroid = scenario.add_real_card(P0, "Ouroboroid", Zone::Battlefield, db);
        let spell = scenario.add_real_card(P0, "Dazzling Reflection", Zone::Hand, db);
        scenario.with_mana_pool(P0, vec![mana(ManaType::White), mana(ManaType::White)]);
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&ouroboroid)
            .expect("Ouroboroid is on the battlefield")
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, counters);
        engine::game::layers::evaluate_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&ouroboroid].power(Reader::Outside),
            Some(power),
            "reach guard: Ouroboroid's power with {counters} counters"
        );

        // The fixture parse gives the spell a second target slot for the
        // prevention's source, so the creature is named for both.
        let outcome = runner
            .cast(spell)
            .target_object(ouroboroid)
            .target_object(ouroboroid)
            .try_resolve()
            .expect("Dazzling Reflection resolves");
        let events = outcome.events().to_vec();

        assert_eq!(runner.life(P0), life_after, "power {power}");
        assert_eq!(
            runner.state().players[0].life_gained_this_turn,
            gained_after,
            "power {power}: the gain counts the rules amount"
        );
        assert_eq!(
            life_changes(&events),
            vec![(P0, power, Some(life_after))],
            "power {power}: one LifeChanged reports the rules amount"
        );
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::PreventDamage,
                    ..
                }
            )),
            "power {power}: the prevention clause resolves"
        );
        assert_eq!(
            runner.state().objects[&spell].zone,
            Zone::Graveyard,
            "power {power}: the spell finishes resolving"
        );
        assert!(runner.state().stack.is_empty(), "power {power}");
        assert!(is_priority(runner.state()), "power {power}");
    }
}

/// Luminescent Rain one below the cap: the named type is applied after the
/// choice is answered, the gain of 2 lands on `i32::MAX` and counts 2. Naming
/// a type P0 does not control gains 0 life, which is no life-gain event
/// (CR 119.9). The control at 20 life gains 2 in full.
#[test]
fn luminescent_rain_one_below_the_cap_applies_the_named_type_and_saturates() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    // (start life, named type, life after, gained after, LifeChanged events)
    type Row = (
        i32,
        &'static str,
        i32,
        u32,
        Vec<(PlayerId, i32, Option<i32>)>,
    );
    let rows: [Row; 3] = [
        (
            i32::MAX - 1,
            "Merfolk",
            i32::MAX,
            2,
            vec![(P0, 2, Some(i32::MAX))],
        ),
        (i32::MAX - 1, "Elf", i32::MAX - 1, 0, vec![]),
        (20, "Merfolk", 22, 2, vec![(P0, 2, Some(22))]),
    ];
    for (start_life, named, life_after, gained_after, expected_changes) in rows {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, start_life);
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Battlefield, db);
        let rain = scenario
            .add_spell_to_hand_from_oracle(P0, "Luminescent Rain", true, LUMINESCENT_RAIN)
            .id();
        let mut runner = scenario.build();
        let _ = runner.cast(rain).commit();

        let mut events = Vec::new();
        for _ in 0..8 {
            if runner.state().stack.is_empty() || !is_priority(runner.state()) {
                break;
            }
            events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("passing priority resolves the spell")
                    .events,
            );
        }
        let WaitingFor::NamedChoice {
            player,
            choice_type: engine::types::ability::ChoiceType::CreatureType { .. },
            options,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "reach guard: the spell asks for a creature type, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, P0);
        assert!(
            options.iter().any(|option| option == "Merfolk"),
            "reach guard: Merfolk is offered: {options:?}"
        );
        events.extend(
            runner
                .act(GameAction::ChooseOption {
                    choice: named.to_string(),
                })
                .expect("the named type is accepted")
                .events,
        );

        assert_eq!(runner.life(P0), life_after, "{start_life} / {named}");
        assert_eq!(
            runner.state().players[0].life_gained_this_turn,
            gained_after,
            "{start_life} / {named}"
        );
        assert_eq!(
            life_changes(&events),
            expected_changes,
            "{start_life} / {named}"
        );
        assert_eq!(
            runner.state().objects[&rain].zone,
            Zone::Graveyard,
            "{start_life} / {named}: the spell finishes resolving"
        );
        assert!(runner.state().stack.is_empty(), "{start_life} / {named}");
        assert!(is_priority(runner.state()), "{start_life} / {named}");
    }
}

/// A loss past `i32::MIN` lands on the limit (CR 107.1b: a life total may be
/// negative) and counts the rules amount. Platinum Angel ("You can't lose the
/// game and your opponents can't win the game.") keeps P1 in the game at
/// `i32::MIN`; once it leaves, the state-based action ends the game (CR 104.3b
/// + CR 704.5a).
#[test]
fn a_loss_past_i32_min_lands_on_the_limit_and_the_player_still_loses() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, i32::MIN + 1);
    let angel = scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    let sign_in_blood = scenario.add_real_card(P0, "Sign in Blood", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    scenario.with_library_top(P1, &["Filler One", "Filler Two", "Filler Three"]);
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Black),
            mana(ManaType::Black),
            mana(ManaType::Blue),
        ],
    );
    let mut runner = scenario.build();

    // Sign in Blood: "Target player draws two cards and loses 2 life."
    let outcome = runner
        .cast(sign_in_blood)
        .target_player(P1)
        .try_resolve()
        .expect("Sign in Blood resolves");
    assert_eq!(runner.life(P1), i32::MIN);
    assert_eq!(runner.state().players[1].life_lost_this_turn, 2);
    assert_eq!(
        life_changes(outcome.events()),
        vec![(P1, -2, Some(i32::MIN))]
    );
    assert!(
        !runner.state().players[1].is_eliminated,
        "Platinum Angel keeps P1 in the game"
    );
    assert!(is_priority(runner.state()));

    // Unsummon: "Return target creature to its owner's hand."
    runner
        .cast(unsummon)
        .target_object(angel)
        .try_resolve()
        .expect("Unsummon resolves");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(winner) } if winner == P0
        ),
        "P1 at i32::MIN loses once Platinum Angel leaves; got {:?}",
        runner.state().waiting_for
    );
}

/// "Whenever you gain life" triggers fire for a player already at `i32::MAX`:
/// Lochmere Serpent's "{B}, Sacrifice a Swamp: You gain 1 life and draw a
/// card." gains 1 that moves the total 0, yet the gain is a life-gain event
/// of the rules amount (CR 119.9), so Ajani's Pridemate ("Whenever you gain
/// life, put a +1/+1 counter on this creature.") and Sanguine Bond ("Whenever
/// you gain life, target opponent loses that much life.") both resolve. The
/// control at 20 life is identical apart from P0's total.
#[test]
fn life_gain_triggers_fire_for_a_player_at_the_cap() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    for (start_life, life_after) in [(i32::MAX, i32::MAX), (20, 21)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, start_life);
        let serpent = scenario.add_real_card(P0, "Lochmere Serpent", Zone::Battlefield, db);
        let pridemate = scenario.add_real_card(P0, "Ajani's Pridemate", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Sanguine Bond", Zone::Battlefield, db);
        let swamp = scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        scenario.with_mana_pool(P0, vec![mana(ManaType::Black)]);
        scenario.with_library_top(P0, &["Filler One", "Filler Two"]);
        let mut runner = scenario.build();
        let hand_before = runner.state().players[0].hand.len();

        let outcome = runner
            .activate(serpent, 1)
            .pay_with(&[swamp])
            .try_resolve()
            .expect("the Serpent's gain resolves with its triggers");

        assert_eq!(runner.life(P0), life_after, "start {start_life}");
        assert_eq!(
            runner.state().players[0].life_gained_this_turn,
            1,
            "start {start_life}"
        );
        assert_eq!(
            runner.state().objects[&pridemate]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(1),
            "start {start_life}: the Pridemate trigger resolved"
        );
        assert_eq!(
            runner.life(P1),
            19,
            "start {start_life}: Sanguine Bond drains 1"
        );
        assert_eq!(
            runner.state().players[1].life_lost_this_turn,
            1,
            "start {start_life}"
        );
        assert_eq!(
            runner.state().players[0].hand.len(),
            hand_before + 1,
            "start {start_life}: the draw runs"
        );
        assert_eq!(
            life_changes(outcome.events()),
            vec![(P0, 1, Some(life_after)), (P1, -1, Some(19))],
            "start {start_life}"
        );
        assert!(runner.state().stack.is_empty(), "start {start_life}");
        assert!(is_priority(runner.state()), "start {start_life}");
    }
}

/// The edit authority (`GameState::apply_resolved_player_edit`, the one place
/// every journaled player-resource edit lands) saturates a life total at the
/// `i32` limits and the per-turn counters at `u32::MAX`, and re-applying the
/// recorded command on the same prefix reproduces the result. Energy and
/// player counters keep the checked edit (an engine numeric limit).
#[test]
fn the_edit_authority_saturates_life_and_keeps_energy_and_player_counters_checked() {
    let player = |state: &GameState| state.players[0].clone();

    // Gain 2 at i32::MAX - 1, and its journal replay on the pre-state.
    let mut state = GameState::new_two_player(7);
    state.players[0].life = i32::MAX - 1;
    let pre_state = state.clone();
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: 2 })
        .expect("the gain saturates");
    assert_eq!(state.players[0].life, i32::MAX);
    assert_eq!(state.players[0].life_gained_this_turn, 2);
    let command = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::PlayerEdit(command)) => Some(command.clone()),
            _ => None,
        })
        .expect("the saturating edit is journaled");
    let mut replay = pre_state;
    replay
        .apply_resolved_player_edit(&command)
        .expect("the recorded command replays");
    assert_eq!(player(&replay), player(&state), "replay is deterministic");

    // Lose 2 at i32::MIN + 1.
    let mut state = GameState::new_two_player(7);
    state.players[0].life = i32::MIN + 1;
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: -2 })
        .expect("the loss saturates");
    assert_eq!(state.players[0].life, i32::MIN);
    assert_eq!(state.players[0].life_lost_this_turn, 2);

    // At exactly the limit the total does not move, yet the counter counts.
    let mut state = GameState::new_two_player(7);
    state.players[0].life = i32::MAX;
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: 1 })
        .expect("a gain at the cap is accepted");
    assert_eq!(state.players[0].life, i32::MAX);
    assert_eq!(state.players[0].life_gained_this_turn, 1);
    let mut state = GameState::new_two_player(7);
    state.players[0].life = i32::MIN;
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: -1 })
        .expect("a loss at the floor is accepted");
    assert_eq!(state.players[0].life, i32::MIN);
    assert_eq!(state.players[0].life_lost_this_turn, 1);

    // The per-turn counters saturate at u32::MAX.
    let mut state = GameState::new_two_player(7);
    state.players[0].life_gained_this_turn = u32::MAX - 1;
    state.players[0].life_lost_this_turn = u32::MAX - 1;
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: 2 })
        .expect("the gained counter saturates");
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: -3 })
        .expect("the lost counter saturates");
    assert_eq!(state.players[0].life, 19);
    assert_eq!(state.players[0].life_gained_this_turn, u32::MAX);
    assert_eq!(state.players[0].life_lost_this_turn, u32::MAX);

    // Energy and Experience keep the checked edit: one below the limit lands
    // on it (reach guard), at the limit the edit is refused unchanged.
    let experience = |delta| ResolvedPlayerEdit::Counter {
        kind: PlayerCounterKind::Experience,
        delta,
    };
    let mut state = GameState::new_two_player(7);
    state.players[0].energy = u32::MAX - 1;
    state
        .players
        .first_mut()
        .expect("P0 is seated")
        .player_counters
        .insert(PlayerCounterKind::Experience, u32::MAX - 1);
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Energy { delta: 1 })
        .expect("energy lands on u32::MAX");
    state
        .resolve_and_apply_player_edit(P0, experience(1))
        .expect("experience lands on u32::MAX");
    assert_eq!(state.players[0].energy, u32::MAX);
    assert_eq!(
        state.players[0].player_counter(&PlayerCounterKind::Experience),
        u32::MAX
    );
    let at_limit = player(&state);
    assert_eq!(
        state.resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Energy { delta: 1 }),
        Err(ResolvedPlayerEditReplayInvariantError::ResourceOverflow)
    );
    assert_eq!(
        state.resolve_and_apply_player_edit(P0, experience(1)),
        Err(ResolvedPlayerEditReplayInvariantError::ResourceOverflow)
    );
    assert_eq!(player(&state), at_limit, "a refused edit changes nothing");
}

/// Soul Conduit ("{6}, {T}: Two target players exchange life totals.") between
/// `i32::MIN` and `i32::MAX`: each player gains or loses `u32::MAX`, the exact
/// difference (CR 701.12c), and lands on the other's previous total; the
/// loss event reports `-i32::MAX`, the clamp. P1 at `i32::MIN` then loses the
/// game (CR 704.5a). The control (5, 20) swaps by 15.
#[test]
fn exchanging_life_totals_across_the_whole_range_lands_exactly() {
    for (p0_start, p1_start, amount, gained) in
        [(i32::MIN, i32::MAX, i32::MAX, u32::MAX), (5, 20, 15, 15)]
    {
        resolve_soul_conduit_exchange(p0_start, p1_start, amount, gained);
    }
}

/// CR 701.12c: the exchanged totals are interior even when the event amounts clamp.
#[test]
fn soul_conduit_logs_only_the_destinations_when_both_amounts_clamp() {
    let result = resolve_soul_conduit_exchange(-2, i32::MAX - 1, i32::MAX, 2_147_483_648);
    assert_life_and_damage_rows(
        &result,
        &[
            life_row(P0, i32::MAX, total_tail(None, i32::MAX - 1)),
            life_row(P1, -i32::MAX, total_tail(None, -2)),
        ],
    );
}

fn resolve_soul_conduit_exchange(
    p0_start: i32,
    p1_start: i32,
    reported_amount: i32,
    exact_amount: u32,
) -> ActionResult {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, p0_start).with_life(P1, p1_start);
    scenario.add_real_card(P0, "Platinum Angel", Zone::Battlefield, db);
    let conduit = scenario.add_real_card(P0, "Soul Conduit", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, mana_pool(ManaType::Colorless, 6));
    let mut runner = scenario.build();

    act_applied(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: conduit,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    for (slot, player) in [P0, P1].into_iter().enumerate() {
        let WaitingFor::TargetSelection {
            player: chooser,
            selection,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected Soul Conduit's target slot {slot}");
        };
        assert_eq!(*chooser, P0);
        assert_eq!(selection.current_slot, slot);
        let target = TargetRef::Player(player);
        assert!(selection.current_legal_targets.contains(&target));
        act_applied(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(target),
            },
        );
    }
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        act_applied(&mut runner, GameAction::PassPriority);
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, conduit);
    assert!(runner.state().objects[&conduit].tapped);
    assert_eq!(runner.state().objects[&conduit].zone, Zone::Battlefield);

    let result = resolve_on_priority_pass(&mut runner);
    assert_eq!(
        life_changes(&result.events),
        [
            (P0, reported_amount, Some(p1_start)),
            (P1, -reported_amount, Some(p0_start)),
        ]
    );
    assert_eq!([runner.life(P0), runner.life(P1)], [p1_start, p0_start]);
    assert_eq!(
        runner.state().players[0].life_gained_this_turn,
        exact_amount
    );
    assert_eq!(runner.state().players[1].life_lost_this_turn, exact_amount);
    assert!(runner.state().stack.is_empty());
    if p0_start < 0 {
        assert!(
            won_by(runner.state(), P0),
            "{:?}",
            runner.state().waiting_for
        );
    } else {
        assert!(is_priority(runner.state()));
    }
    result
}

/// Angel of Grace ("{4}{W}{W}, Exile this card from your graveyard: Your life
/// total becomes 10.") from `i32::MIN`: P0 gains 2,147,483,658, the exact
/// difference (CR 119.5), and lands on 10; the event reports `i32::MAX`. The
/// control from 20 loses 10.
#[test]
fn setting_life_from_i32_min_lands_exactly_on_the_target() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    // (start, LifeChanged amount, gained, lost)
    for (start, amount, gained, lost) in [(i32::MIN, i32::MAX, 2_147_483_658, 0), (20, -10, 0, 10)]
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, start);
        scenario.add_real_card(P0, "Platinum Angel", Zone::Battlefield, db);
        let angel = scenario.add_real_card(P0, "Angel of Grace", Zone::Graveyard, db);
        scenario.with_mana_pool(P0, mana_pool(ManaType::White, 6));
        let mut runner = scenario.build();

        let outcome = runner
            .activate(angel, 0)
            .try_resolve()
            .expect("Angel of Grace's ability resolves");

        assert_eq!(
            life_changes(outcome.events()),
            vec![(P0, amount, Some(10))],
            "start {start}"
        );
        assert_eq!(runner.life(P0), 10, "start {start}");
        assert_eq!(runner.state().players[0].life_gained_this_turn, gained);
        assert_eq!(runner.state().players[0].life_lost_this_turn, lost);
        assert_eq!(
            runner.state().objects[&angel].zone,
            Zone::Exile,
            "reach guard: the exile cost was paid"
        );
        assert!(runner.state().stack.is_empty(), "start {start}");
        assert!(is_priority(runner.state()), "start {start}");
    }
}

/// Tree of Perdition ("{T}: Exchange target opponent's life total with this
/// creature's toughness.", 0/13) against an opponent at `i32::MIN`: P1 gains
/// 2,147,483,661 (CR 701.12g) and lands on 13; the Tree's toughness becomes
/// `i32::MIN` (CR 613.4b), so it is put into its owner's graveyard (CR 704.5f).
/// Platinum Angel keeps P1 in the game at `i32::MIN` before the exchange.
#[test]
fn exchanging_life_with_toughness_from_i32_min_lands_exactly() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, i32::MIN);
    scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    let tree = scenario.add_real_card(P0, "Tree of Perdition", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let outcome = runner
        .activate(tree, 0)
        .target_player(P1)
        .try_resolve()
        .expect("Tree of Perdition's exchange resolves");

    assert_eq!(
        life_changes(outcome.events()),
        vec![(P1, i32::MAX, Some(13))]
    );
    assert_eq!(runner.life(P1), 13);
    assert_eq!(
        runner.state().players[1].life_gained_this_turn,
        2_147_483_661
    );
    assert!(
        !runner.state().players[1].is_eliminated,
        "reach guard: P1 stays in the game"
    );
    assert_eq!(runner.state().objects[&tree].zone, Zone::Graveyard);
    assert!(runner.state().players[0].graveyard.contains(&tree));
    assert!(runner.state().stack.is_empty());
    assert!(is_priority(runner.state()));
}

/// Two-Headed Giant: a life change adjusts the team's shared total (CR 810.9),
/// which stops at the `i32` limit the change moves toward; the acting
/// player's field takes the change first and only what it cannot hold moves
/// to the teammate. The event and the gained/lost counter report the rules
/// amount. A team whose total reaches 0 or less loses (CR 810.8c).
#[test]
fn two_headed_giant_life_changes_cap_at_the_team_total() {
    // (P0, P1, gain?, amount, fields after, shared total on the event, team lost?)
    type Row = (i32, i32, bool, u32, (i32, i32), i32, bool);
    let rows: [Row; 5] = [
        (
            i32::MAX - 10,
            5,
            true,
            100,
            (i32::MAX - 5, 5),
            i32::MAX,
            false,
        ),
        (
            i32::MAX - 1,
            -100,
            true,
            50,
            (i32::MAX, -51),
            i32::MAX - 51,
            false,
        ),
        (
            i32::MIN + 10,
            -5,
            false,
            100,
            (i32::MIN + 5, -5),
            i32::MIN,
            true,
        ),
        (
            i32::MIN + 1,
            100,
            false,
            50,
            (i32::MIN, 51),
            i32::MIN + 51,
            true,
        ),
        (15, 15, true, 5, (20, 15), 35, false),
    ];
    for (p0, p1, gain, amount, fields_after, new_total, team_lost) in rows {
        let label = format!("({p0}, {p1}) {} {amount}", if gain { "+" } else { "-" });
        let mut scenario = two_headed_giant();
        scenario.with_life(P0, p0);
        scenario.with_life(P1, p1);
        let mut runner = scenario.build();
        runner.state_mut().debug_mode = true;
        let action = if gain {
            DebugAction::GainLife {
                player_id: P0,
                amount,
            }
        } else {
            DebugAction::LoseLife {
                player_id: P0,
                amount,
            }
        };
        let result = runner
            .act(GameAction::Debug(action))
            .expect("the debug life change applies");

        let signed = if gain {
            i32::try_from(amount).unwrap()
        } else {
            -i32::try_from(amount).unwrap()
        };
        assert_eq!(
            life_changes(&result.events),
            vec![(P0, signed, Some(new_total))],
            "{label}"
        );
        assert_eq!(team_a_fields(runner.state()), fields_after, "{label}");
        let (gained, lost) = if gain { (amount, 0) } else { (0, amount) };
        assert_eq!(
            (
                runner.state().players[0].life_gained_this_turn,
                runner.state().players[0].life_lost_this_turn,
            ),
            (gained, lost),
            "{label}: the acting player counts the rules amount"
        );
        assert_eq!(
            (
                runner.state().players[1].life_gained_this_turn,
                runner.state().players[1].life_lost_this_turn,
            ),
            (0, 0),
            "{label}: the teammate's counters do not move"
        );
        if team_lost {
            assert!(
                won_by(runner.state(), P2),
                "{label}: got {:?}",
                runner.state().waiting_for
            );
        } else {
            assert!(is_priority(runner.state()), "{label}");
        }
    }

    // The cap row's team total is exactly i32::MAX.
    let mut scenario = two_headed_giant();
    scenario.with_life(P0, i32::MAX - 10);
    scenario.with_life(P1, 5);
    let mut runner = scenario.build();
    runner.state_mut().debug_mode = true;
    runner
        .act(GameAction::Debug(DebugAction::GainLife {
            player_id: P0,
            amount: 100,
        }))
        .expect("the debug gain applies");
    assert_eq!(fields_sum(runner.state(), &[P0, P1]), i64::from(i32::MAX));
}

/// The edit authority caps a Two-Headed Giant team's shared total and stores
/// the change acting field first (CR 810.9), and replaying the journaled
/// command on the same prefix reproduces both fields, also where the change
/// spills onto the teammate's field. A total outside `i32` (two members at
/// `i32::MAX`) is never moved past the limit by a gain and moves exactly by a
/// loss. A player who has left the game adjusts only its own total, also beside
/// a departed teammate whose field has room.
#[test]
fn the_edit_authority_caps_a_shared_life_total_and_replays_its_spread() {
    let fields = |state: &GameState| -> Vec<i32> {
        state.players.iter().map(|player| player.life).collect()
    };
    // Team A at `(p0, p1)`, P0 changes by `delta`: the edited state, and the
    // journaled command replayed on the same prefix.
    let edit_and_replay = |p0: i32, p1: i32, delta: i32| -> (GameState, GameState) {
        let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
        state.players[0].life = p0;
        state.players[1].life = p1;
        let pre_state = state.clone();
        state
            .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta })
            .expect("the life change is accepted");
        let command = state
            .resolved_rules_journal
            .entries()
            .iter()
            .find_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::PlayerEdit(command)) => Some(command.clone()),
                _ => None,
            })
            .expect("the edit is journaled");
        assert_eq!(command.edit, ResolvedPlayerEdit::Life { delta });
        let mut replay = pre_state;
        replay
            .apply_resolved_player_edit(&command)
            .expect("the recorded command replays");
        (state, replay)
    };

    // Cap: (MAX - 10, 5) + 100 -> (MAX - 5, 5), and its journal replay.
    let (state, replay) = edit_and_replay(i32::MAX - 10, 5, 100);
    assert_eq!(team_a_fields(&state), (i32::MAX - 5, 5));
    assert_eq!(fields_sum(&state, &[P0, P1]), i64::from(i32::MAX));
    assert_eq!(state.players[0].life_gained_this_turn, 100);
    assert_eq!(fields(&replay), fields(&state), "the capped change replays");
    assert_eq!(replay.players[0], state.players[0]);

    // Spill: (MAX - 1, -100) + 50 -> P0's field takes 1, the spread moves 49
    // onto P1's (CR 810.9 + CR 810.9a), and its journal replay.
    let (state, replay) = edit_and_replay(i32::MAX - 1, -100, 50);
    assert_eq!(team_a_fields(&state), (i32::MAX, -51));
    assert_eq!(fields_sum(&state, &[P0, P1]), i64::from(i32::MAX) - 51);
    assert_eq!(state.players[0].life_gained_this_turn, 50);
    assert_eq!(fields(&replay), fields(&state), "the spread replays");
    assert_eq!(
        (&replay.players[0], &replay.players[1]),
        (&state.players[0], &state.players[1])
    );

    // A team total outside `i32`: a gain does not move it, a loss moves it
    // by exactly the amount, on the acting field.
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
    state.players[0].life = i32::MAX;
    state.players[1].life = i32::MAX;
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: 1 })
        .expect("a gain past the cap is accepted");
    assert_eq!(team_a_fields(&state), (i32::MAX, i32::MAX));
    assert_eq!(state.players[0].life_gained_this_turn, 1);
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: -1 })
        .expect("a loss is accepted");
    assert_eq!(team_a_fields(&state), (i32::MAX - 1, i32::MAX));
    assert_eq!(state.players[0].life_lost_this_turn, 1);

    // A player who has left the game adjusts only its own total, also beside a
    // departed teammate whose field has room: team A has left the game, both
    // members together (CR 810.8a), with P1's field at the cap.
    let mut state = GameState::new(FormatConfig::two_headed_giant(), 4, 7);
    state.players[0].life = -100;
    state.players[1].life = i32::MAX;
    state.players[0].is_eliminated = true;
    state.players[1].is_eliminated = true;
    state
        .resolve_and_apply_player_edit(P1, ResolvedPlayerEdit::Life { delta: 5 })
        .expect("the departed player's gain is accepted");
    assert_eq!(state.players[1].life, i32::MAX);
    assert_eq!(state.players[1].life_gained_this_turn, 5);
    assert_eq!(
        state.players[0].life, -100,
        "the departed teammate's field takes no part of the gain"
    );
}

/// Archenemy Commander: the heroes share one life total (CR 904.13b), which a life change
/// adjusts as in Two-Headed Giant (CR 810.9). With the heroes' fields at (`i32::MAX`,
/// `i32::MAX - 2`, `i32::MIN`), a shared total of `i32::MAX - 3`, P1 casts Whitesun's Passage
/// ("You gain 5 life."). The total stops at `i32::MAX` (an engine storage limit,
/// `arithmetic::saturating_life_total`), so it moves by 3, stored on P1's field first and then
/// on each teammate's in turn (`players::spread_life_change`): P1's field is full, P2's takes 2
/// and P3's takes the last 1. The `LifeChanged` event and P1's gained counter report the rules
/// amount, 5 (CR 119.3), and the archenemy's own total does not move.
#[test]
fn an_archenemy_commander_gain_spills_past_the_first_teammate_at_the_cap() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let p3 = PlayerId(3);
    let heroes = [P1, P2, p3];
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy_commander(), 4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for (hero, life) in heroes.into_iter().zip([i32::MAX, i32::MAX - 2, i32::MIN]) {
        scenario.with_life(hero, life);
    }
    let passage = scenario.add_real_card(P1, "Whitesun's Passage", Zone::Hand, db);
    scenario.with_mana_pool(P1, mana_pool(ManaType::White, 2));
    let mut runner = scenario.build();
    let archenemy_life = runner.life(P0);
    assert_eq!(
        fields_sum(runner.state(), &[P1, P2, PlayerId(3)]),
        i64::from(i32::MAX) - 3,
        "REACH-GUARD: the heroes' shared total is 3 below the cap"
    );

    // CR 117.3d: the archenemy, the active player, passes and P1 receives priority.
    runner
        .act(GameAction::PassPriority)
        .expect("the archenemy passes priority");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 holds priority, got {:?}",
        runner.state().waiting_for
    );
    let outcome = runner.cast(passage).resolve();

    assert_eq!(
        life_changes(outcome.events()),
        vec![(P1, 5, Some(i32::MAX))]
    );
    assert_eq!(
        heroes.map(|hero| runner.life(hero)),
        [i32::MAX, i32::MAX, i32::MIN + 1]
    );
    assert_eq!(
        fields_sum(runner.state(), &[P1, P2, PlayerId(3)]),
        i64::from(i32::MAX)
    );
    assert_eq!(
        heroes.map(|hero| runner.state().players[usize::from(hero.0)].life_gained_this_turn),
        [5, 0, 0],
        "the acting hero counts the rules amount; the teammates' counters do not move"
    );
    assert_eq!(
        runner.life(P0),
        archenemy_life,
        "the archenemy's total does not move"
    );
    assert!(
        runner
            .state()
            .players
            .iter()
            .all(|player| !player.is_eliminated),
        "the heroes' total is above 0 (CR 810.8c)"
    );
    assert_eq!(runner.state().objects[&passage].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(is_priority(runner.state()));
}

/// Angel of Grace ("Your life total becomes 10.") in Two-Headed Giant sets
/// the team's total to 10 (CR 810.9c): P0 gains or loses the difference from
/// the team's exact total (CR 810.9a), which a hand-built state may put outside
/// `i32`; the difference lands exactly while it is at most `u32::MAX`, as in
/// every row here, and the part of a change P0's field cannot hold is stored on
/// the teammate's. A loss past `i32::MAX` reports `-i32::MAX`, the clamp.
#[test]
fn two_headed_giant_set_life_lands_the_team_on_its_target() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    // (P0, P1, fields after, LifeChanged, gained, lost)
    type Row = (i32, i32, (i32, i32), (PlayerId, i32, Option<i32>), u32, u32);
    let rows: [Row; 3] = [
        (
            i32::MAX,
            i32::MIN + 5,
            (i32::MAX, i32::MIN + 11),
            (P0, 6, Some(10)),
            6,
            0,
        ),
        (
            i32::MAX,
            i32::MAX,
            (i32::MIN + 11, i32::MAX),
            (P0, -i32::MAX, Some(10)),
            0,
            4_294_967_284,
        ),
        (15, 15, (-5, 15), (P0, -20, Some(10)), 0, 20),
    ];
    for (p0, p1, fields_after, change, gained, lost) in rows {
        let mut scenario = two_headed_giant();
        scenario.with_life(P0, p0);
        scenario.with_life(P1, p1);
        let angel = scenario.add_real_card(P0, "Angel of Grace", Zone::Graveyard, db);
        scenario.with_mana_pool(P0, mana_pool(ManaType::White, 6));
        let mut runner = scenario.build();

        let outcome = runner
            .activate(angel, 0)
            .try_resolve()
            .expect("Angel of Grace's ability resolves");

        assert_eq!(life_changes(outcome.events()), vec![change], "({p0}, {p1})");
        assert_eq!(team_a_fields(runner.state()), fields_after, "({p0}, {p1})");
        assert_eq!(fields_sum(runner.state(), &[P0, P1]), 10, "({p0}, {p1})");
        assert_eq!(
            (
                runner.state().players[0].life_gained_this_turn,
                runner.state().players[0].life_lost_this_turn,
            ),
            (gained, lost),
            "({p0}, {p1})"
        );
        assert_eq!(runner.state().objects[&angel].zone, Zone::Exile);
        assert!(runner.state().stack.is_empty(), "({p0}, {p1})");
        assert!(is_priority(runner.state()), "({p0}, {p1})");
    }
}

/// Beacon of Immortality ("Double target player's life total.") on a player
/// at `i32::MIN`: doubling is a loss of 2,147,483,648 (CR 701.10d), which the
/// total cannot move past, and the event reports `-i32::MAX`, the clamp.
/// Platinum Angel keeps P0 in the game.
#[test]
fn doubling_a_life_total_at_i32_min_reports_the_clamped_loss() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, i32::MIN);
    scenario.add_real_card(P0, "Platinum Angel", Zone::Battlefield, db);
    let beacon = scenario
        .add_spell_to_hand_from_oracle(P0, "Beacon of Immortality", true, BEACON_OF_IMMORTALITY)
        .id();
    let mut runner = scenario.build();

    let outcome = runner
        .cast(beacon)
        .target_player(P0)
        .try_resolve()
        .expect("Beacon of Immortality resolves");

    assert_eq!(
        life_changes(outcome.events()),
        vec![(P0, -i32::MAX, Some(i32::MIN))]
    );
    assert_eq!(runner.life(P0), i32::MIN);
    assert_eq!(runner.state().players[0].life_lost_this_turn, 2_147_483_648);
    assert!(!runner.state().players[0].is_eliminated);
    assert!(runner.state().stack.is_empty());
    assert!(is_priority(runner.state()));
}

/// A Two-Headed Giant cap row: team A's fields before, team A's fields after,
/// and P0's `LifeChanged` new total.
type TeamCapRow = ((i32, i32), (i32, i32), i32);

/// CR 810.4 + CR 810.9: a Two-Headed Giant team's shared total caps as one
/// total. P0 casts Revitalize ("You gain 3 life.\nDraw a card."); the team's
/// total moves toward `i32::MAX` and stops there, stored on P0's field first
/// and then on the teammate's. Ajani's Pridemate ("Whenever you gain life, put
/// a +1/+1 counter on this creature.") under P0 triggers on the gain of the
/// rules amount (CR 119.9); the one under teammate P1 does not, as P1 gained no
/// life. The opposing team's fields do not move.
#[test]
fn a_two_headed_giant_team_caps_as_one_total_when_a_member_gains() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    // (team A fields before, team A fields after, P0's LifeChanged new total)
    let rows: [TeamCapRow; 3] = [
        ((i32::MAX - 16, 15), (i32::MAX - 15, 15), i32::MAX),
        ((i32::MAX, -5), (i32::MAX, -2), i32::MAX - 2),
        ((15, 15), (18, 15), 33),
    ];
    for (before, after, new_total) in rows {
        let mut scenario = two_headed_giant();
        scenario.with_life(P0, before.0).with_life(P1, before.1);
        let p0_pridemate = scenario.add_real_card(P0, "Ajani's Pridemate", Zone::Battlefield, db);
        let p1_pridemate = scenario.add_real_card(P1, "Ajani's Pridemate", Zone::Battlefield, db);
        let revitalize = scenario.add_real_card(P0, "Revitalize", Zone::Hand, db);
        scenario.with_mana_pool(P0, mana_pool(ManaType::White, 2));
        scenario.with_library_top(P0, &["Filler One", "Filler Two"]);
        let mut runner = scenario.build();
        let opposing = (runner.life(P2), runner.life(PlayerId(3)));

        let outcome = runner
            .cast(revitalize)
            .try_resolve()
            .expect("Revitalize resolves");

        assert_eq!(team_a_fields(runner.state()), after, "{before:?}");
        assert_eq!(
            life_changes(outcome.events()),
            vec![(P0, 3, Some(new_total))],
            "{before:?}: one LifeChanged reports the rules amount"
        );
        assert_eq!(
            (
                runner.state().players[0].life_gained_this_turn,
                runner.state().players[1].life_gained_this_turn,
            ),
            (3, 0),
            "{before:?}"
        );
        let plus_one = |id: ObjectId| {
            runner.state().objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        };
        assert_eq!(
            (plus_one(p0_pridemate), plus_one(p1_pridemate)),
            (1, 0),
            "{before:?}: only the gaining player's Pridemate triggers"
        );
        assert_eq!(
            (runner.life(P2), runner.life(PlayerId(3))),
            opposing,
            "{before:?}: the opposing team does not move"
        );
        assert_eq!(runner.state().objects[&revitalize].zone, Zone::Graveyard);
        assert!(runner.state().stack.is_empty(), "{before:?}");
        assert!(is_priority(runner.state()), "{before:?}");
    }
    let mut scenario = two_headed_giant();
    scenario.with_life(P0, i32::MAX - 16).with_life(P1, 15);
    let revitalize = scenario.add_real_card(P0, "Revitalize", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana_pool(ManaType::White, 2));
    scenario.with_library_top(P0, &["Filler One"]);
    let mut runner = scenario.build();
    runner
        .cast(revitalize)
        .try_resolve()
        .expect("Revitalize resolves");
    assert_eq!(fields_sum(runner.state(), &[P0, P1]), i64::from(i32::MAX));
}

/// CR 119.3: Dazzling Reflection ("You gain life equal to target
/// creature's power. The next time that creature would deal damage this turn,
/// prevent that damage.") on Ouroboroid at power `i32::MAX`, doubled by Boon
/// Reflection ("If you would gain life, you gain twice that much life
/// instead."), gains 4,294,967,294: the applier's amount is exact past `i32`,
/// the settle step applies it as two edits of `i32::MAX` each, the total stops
/// at `i32::MAX` and the gained counter holds the whole amount. The event
/// reports `i32::MAX`, the clamp, and Sanguine Bond ("Whenever you gain life,
/// target opponent loses that much life.") reads that much as `i32::MAX`.
/// Platinum Angel keeps P1 in the game.
#[test]
fn a_doubled_gain_past_i32_max_settles_in_full_and_that_much_reads_the_clamp() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Boon Reflection", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Sanguine Bond", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    let ouroboroid = scenario.add_real_card(P0, "Ouroboroid", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Dazzling Reflection", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![mana(ManaType::White), mana(ManaType::White)]);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&ouroboroid)
        .expect("Ouroboroid is on the battlefield")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, u32::MAX);
    engine::game::layers::evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&ouroboroid].power(Reader::Outside),
        Some(i32::MAX),
        "reach guard: Ouroboroid's power reads the cap"
    );

    let outcome = runner
        .cast(spell)
        .target_object(ouroboroid)
        .target_object(ouroboroid)
        .try_resolve()
        .expect("Dazzling Reflection resolves with Sanguine Bond's trigger");

    assert_eq!(runner.life(P0), i32::MAX);
    assert_eq!(
        runner.state().players[0].life_gained_this_turn,
        4_294_967_294
    );
    assert_eq!(runner.life(P1), -2_147_483_627);
    assert_eq!(runner.state().players[1].life_lost_this_turn, 2_147_483_647);
    assert_eq!(
        life_changes(outcome.events()),
        vec![
            (P0, i32::MAX, Some(i32::MAX)),
            (P1, -i32::MAX, Some(-2_147_483_627)),
        ]
    );
    assert!(!runner.state().players[1].is_eliminated);
    assert!(runner.state().stack.is_empty());
    assert!(is_priority(runner.state()));
}

fn act_applied(runner: &mut GameRunner, action: GameAction) -> ActionResult {
    let result = runner.act(action).expect("fixture action is legal");
    assert_eq!(result.disposition, ActionDisposition::Applied);
    result
}

fn resolve_on_priority_pass(runner: &mut GameRunner) -> ActionResult {
    // CR 117.4: pass with every holding seat, without merging action results.
    for _ in 0..16 {
        assert!(
            is_priority(runner.state()),
            "{:?}",
            runner.state().waiting_for
        );
        let result = act_applied(runner, GameAction::PassPriority);
        if runner.state().stack.is_empty() {
            return result;
        }
        assert!(!result.events.iter().any(is_life_or_damage_event));
        assert_life_and_damage_rows(&result, &[]);
    }
    panic!("the stack did not resolve within 16 priority passes");
}

fn resolve_committed_spell(runner: &mut GameRunner, spell: ObjectId) -> ActionResult {
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].id, spell);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    let result = resolve_on_priority_pass(runner);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(is_priority(runner.state()));
    result
}

fn is_life_or_damage_event(event: &GameEvent) -> bool {
    matches!(
        event,
        GameEvent::LifeChanged { .. }
            | GameEvent::DamageDealt { .. }
            | GameEvent::CombatDamageDealtToPlayer { .. }
            | GameEvent::PlayerCounterChanged {
                counter_kind: PlayerCounterKind::Poison,
                ..
            }
    )
}

fn player_hits(events: &[GameEvent]) -> Vec<(ObjectId, PlayerId, u32, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(player),
                amount,
                is_combat,
                ..
            } => Some((*source_id, *player, *amount, *is_combat)),
            _ => None,
        })
        .collect()
}

fn life_and_damage_row(entry: &GameLogEntry) -> Option<&[LogSegment]> {
    let segments = entry.segments.as_slice();
    // The verb and unit, not the amount, target, or suffix, select candidate rows.
    match segments {
        [_, LogSegment::Text(verb), _, LogSegment::Text(unit), ..]
            if (matches!(verb.as_str(), " loses " | " gains ") && unit == " life")
                || (verb == " deals "
                    && matches!(unit.as_str(), " damage to " | " combat damage to "))
                || (verb == " is dealt " && unit == " combat damage by ")
                || matches!(unit.as_str(), " poison counter" | " poison counters") =>
        {
            Some(segments)
        }
        // DamagePrevented puts the unit immediately after the amount.
        [_, LogSegment::Text(unit), ..] if unit == " damage to " => Some(segments),
        _ => None,
    }
}

fn assert_life_and_damage_rows(result: &ActionResult, expected: &[Vec<LogSegment>]) {
    assert_exact_log_rows(
        result.log_entries.iter().filter_map(life_and_damage_row),
        expected,
    );
}

fn assert_exact_log_rows<'a>(
    actual: impl Iterator<Item = &'a [LogSegment]>,
    expected: &[Vec<LogSegment>],
) {
    let actual: Vec<_> = actual.collect();
    assert_eq!(
        actual.len(),
        expected.len(),
        "published life/damage rows: {actual:?}"
    );
    for (actual, expected) in actual.into_iter().zip(expected) {
        let prefix_len = if matches!(expected.get(4), Some(LogSegment::PlayerName { .. })) {
            5
        } else {
            4
        };
        assert_eq!(
            actual.get(..prefix_len),
            Some(&expected[..prefix_len]),
            "published row prefix"
        );
        assert_eq!(
            &actual[prefix_len..],
            &expected[prefix_len..],
            "published row suffix after {:?}",
            &expected[..prefix_len]
        );
    }
}

fn assert_damage_spell_rows(result: &ActionResult, expected: &[Vec<LogSegment>]) {
    let life_rows = result
        .log_entries
        .iter()
        .filter(|entry| entry.category == LogCategory::Life)
        .map(|entry| entry.segments.as_slice());
    assert_exact_log_rows(life_rows, expected);
    for entry in &result.log_entries {
        assert!(
            entry.category == LogCategory::Life || life_and_damage_row(entry).is_none(),
            "unexpected life/damage row outside the Life category: {entry:?}"
        );
        if entry
            .segments
            .iter()
            .any(|segment| matches!(segment, LogSegment::Number(n) if *n < 0))
        {
            // A negative chip is allowed only in an exact row asserted above.
            assert!(
                expected.contains(&entry.segments),
                "unexpected negative number: {:?}",
                entry.segments
            );
        }
    }
}

/// Drive the Fling/Shock cast and keep every action's published log in scope.
fn resolve_damage_spell_at_p1(
    runner: &mut GameRunner,
    spell: ObjectId,
    sacrifice: Option<ObjectId>,
) -> ActionResult {
    let mut action = GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    let mut committed = false;
    for _ in 0..16 {
        let result = act_applied(runner, action);
        let state = runner.state();
        action = match &state.waiting_for {
            WaitingFor::TargetSelection { selection, .. } => {
                let target = TargetRef::Player(P1);
                assert!(selection.current_legal_targets.contains(&target));
                GameAction::ChooseTarget {
                    target: Some(target),
                }
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                choices,
                ..
            } => {
                let card = sacrifice.expect("only Fling has a sacrifice cost");
                assert!(choices.contains(&card));
                GameAction::SelectCards { cards: vec![card] }
            }
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } if committed && state.stack.is_empty() => {
                assert_eq!(state.objects[&spell].zone, Zone::Graveyard);
                return result;
            }
            WaitingFor::Priority { .. } => {
                assert_eq!(state.stack.len(), 1);
                assert_eq!(state.stack[0].id, spell);
                assert_eq!(state.objects[&spell].zone, Zone::Stack);
                if let Some(card) = sacrifice {
                    assert_eq!(state.objects[&card].zone, Zone::Graveyard);
                }
                committed = true;
                GameAction::PassPriority
            }
            prompt => panic!("unexpected prompt during damage spell: {prompt:?}"),
        };
        assert!(!result.events.iter().any(is_life_or_damage_event));
        assert_damage_spell_rows(&result, &[]);
    }
    panic!("the damage spell did not finish within 16 actions");
}

fn words(text: &str) -> LogSegment {
    LogSegment::Text(text.to_string())
}

fn player_name(player_id: PlayerId) -> LogSegment {
    LogSegment::PlayerName {
        name: format!("Player {}", player_id.0 + 1),
        player_id,
    }
}

fn total_tail(old: Option<i32>, new: i32) -> impl Iterator<Item = LogSegment> {
    [words(" (")]
        .into_iter()
        .chain(
            old.into_iter()
                .flat_map(|old| [LogSegment::Number(old), words(" → ")]),
        )
        .chain([LogSegment::Number(new), words(")")])
}

fn life_row(
    player: PlayerId,
    amount: i32,
    tail: impl IntoIterator<Item = LogSegment>,
) -> Vec<LogSegment> {
    [
        player_name(player),
        words(if amount < 0 { " loses " } else { " gains " }),
        LogSegment::Number(amount.abs()),
        words(" life"),
    ]
    .into_iter()
    .chain(tail)
    .collect()
}

fn damage_row(
    source: (ObjectId, &str),
    target: PlayerId,
    amount: i32,
    unit: &str,
    tail: impl IntoIterator<Item = LogSegment>,
) -> Vec<LogSegment> {
    [
        LogSegment::CardName {
            name: source.1.to_string(),
            object_id: source.0,
        },
        words(" deals "),
        LogSegment::Number(amount),
        words(unit),
        player_name(target),
    ]
    .into_iter()
    .chain(tail)
    .collect()
}

/// CR 120.3a: Fling ("As an additional cost to cast this spell, sacrifice a
/// creature.\nFling deals damage equal to the sacrificed creature's power to
/// any target.") sacrificing Ouroboroid at power `i32::MAX` deals 2,147,483,647
/// damage to P1, and Bloodletter of Aclazotz ("If an opponent would lose life
/// during your turn, they lose twice that much life instead.") doubles the
/// loss to 4,294,967,294. The log shows the damage row and the life-loss row:
/// the loss event reports `-i32::MAX`, the clamp, which may stand for a larger
/// loss, so it does not hide behind the equal-reading damage row. Platinum
/// Angel keeps P1 in the game at `i32::MIN`.
#[test]
fn fling_under_bloodletter_logs_the_damage_and_the_doubled_loss() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Bloodletter of Aclazotz", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    let ouroboroid = scenario.add_real_card(P0, "Ouroboroid", Zone::Battlefield, db);
    let fling = scenario.add_real_card(P0, "Fling", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red), mana(ManaType::Red)]);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&ouroboroid)
        .expect("Ouroboroid is on the battlefield")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, u32::MAX);
    engine::game::layers::evaluate_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&ouroboroid].power(Reader::Outside),
        Some(i32::MAX),
        "reach guard: Ouroboroid's power reads the cap"
    );

    let result = resolve_damage_spell_at_p1(&mut runner, fling, Some(ouroboroid));

    assert_eq!(runner.life(P1), i32::MIN);
    assert_eq!(runner.state().players[1].life_lost_this_turn, 4_294_967_294);
    assert!(!runner.state().players[1].is_eliminated);
    assert_eq!(
        life_changes(&result.events),
        [(P1, -i32::MAX, Some(i32::MIN))]
    );
    assert_eq!(
        player_hits(&result.events),
        [(fling, P1, i32::MAX as u32, false)]
    );
    assert_damage_spell_rows(
        &result,
        &[
            life_row(P1, -i32::MAX, total_tail(None, i32::MIN)),
            damage_row((fling, "Fling"), P1, i32::MAX, " damage to ", []),
        ],
    );
}

/// Furnace of Rath ("If a source would deal damage to a permanent or player,
/// it deals double that damage to that permanent or player instead.") and
/// Bloodletter of Aclazotz under P0, on P0's turn: Shock ("Shock deals 2 damage
/// to any target.") at P1 deals 4 damage, and the loss is doubled to 8, so
/// both rows are logged (CR 120.3a: the loss differs from the damage).
#[test]
fn furnace_and_bloodletter_log_both_rows() {
    let (runner, result, shock) = furnace_shock(20, true);
    assert_eq!(runner.life(P1), 12);
    assert_eq!(life_changes(&result.events), [(P1, -8, Some(12))]);
    assert_damage_spell_rows(
        &result,
        &[
            life_row(P1, -8, total_tail(Some(20), 12)),
            damage_row((shock, "Shock"), P1, 4, " damage to ", []),
        ],
    );
}

/// Furnace of Rath alone: Shock at P1 deals 4 damage and P1 loses 4 life. The
/// loss repeats the damage (CR 120.3a), so the log shows only the damage row.
#[test]
fn furnace_alone_hides_the_equal_loss_row() {
    let (runner, result, shock) = furnace_shock(20, false);
    assert_eq!(runner.life(P1), 16);
    assert_eq!(life_changes(&result.events), [(P1, -4, Some(16))]);
    assert_damage_spell_rows(
        &result,
        &[damage_row(
            (shock, "Shock"),
            P1,
            4,
            " damage to ",
            total_tail(Some(20), 16),
        )],
    );
}

/// CR 120.3a + CR 614.6: the doubled hit causes life loss even when storage caps it.
#[test]
fn furnace_shock_logs_the_destination_limit_without_a_separate_loss() {
    let (runner, result, shock) = furnace_shock(i32::MIN + 1, false);
    assert_eq!(life_changes(&result.events), [(P1, -4, Some(i32::MIN))]);
    assert_eq!(runner.life(P1), i32::MIN);
    assert_eq!(runner.state().players[1].life_lost_this_turn, 4);
    assert!(!runner.state().players[1].is_eliminated);
    assert_damage_spell_rows(
        &result,
        &[damage_row(
            (shock, "Shock"),
            P1,
            4,
            " damage to ",
            total_tail(None, i32::MIN),
        )],
    );
}

fn furnace_shock(p1_start: i32, bloodletter: bool) -> (GameRunner, ActionResult, ObjectId) {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, p1_start);
    scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
    if bloodletter {
        scenario.add_real_card(P0, "Bloodletter of Aclazotz", Zone::Battlefield, db);
    }
    if p1_start < 0 {
        scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    }
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red)]);
    let mut runner = scenario.build();
    let result = resolve_damage_spell_at_p1(&mut runner, shock, None);
    assert_eq!(player_hits(&result.events), [(shock, P1, 4, false)]);
    (runner, result, shock)
}

/// CR 120.3a + CR 810.4 + CR 810.9: each Flame Rift hit affects one seat,
/// but the first hit to each team reports an intermediate value of its shared pool.
#[test]
fn flame_rift_logs_each_hits_own_shared_life_reading() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = two_headed_giant();
    let rift = scenario.add_real_card(P0, "Flame Rift", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Red), mana(ManaType::Colorless)]);
    let mut runner = scenario.build();
    let seats = [P0, P1, P2, P3];
    assert_eq!(
        seats.map(|seat| team_life_total(runner.state(), seat)),
        [30; 4]
    );

    runner.cast(rift).commit();
    let result = resolve_committed_spell(&mut runner, rift);

    let mut events = result
        .events
        .iter()
        .filter(|event| is_life_or_damage_event(event));
    let mut hit_seats = [false; 4];
    let mut pools = [30; 2];
    let expected: [Vec<LogSegment>; 4] = std::array::from_fn(|_| {
        let Some(GameEvent::LifeChanged {
            player_id,
            amount: -4,
            new_total,
            damage_source,
            ..
        }) = events.next()
        else {
            panic!(
                "each Flame Rift hit needs one preceding loss: {:?}",
                result.events
            );
        };
        let seat = usize::from(player_id.0);
        assert!(!hit_seats[seat], "duplicate hit to {player_id:?}");
        hit_seats[seat] = true;
        assert_eq!(damage_source.0, Some(rift));
        let pool = &mut pools[seat / 2];
        *pool -= 4;
        assert_eq!(new_total.total(), Some(*pool));
        assert!(
            matches!(
                events.next(),
                Some(GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Player(target),
                    amount: 4,
                    is_combat: false,
                    ..
                }) if *source_id == rift && target == player_id
            ),
            "Flame Rift must hit the seat whose loss just settled: {player_id:?}"
        );
        damage_row(
            (rift, "Flame Rift"),
            *player_id,
            4,
            " damage to ",
            total_tail(None, *pool),
        )
    });
    assert_eq!(
        events.next(),
        None,
        "only one loss and one hit for each seat"
    );
    assert_eq!(
        seats.map(|seat| team_life_total(runner.state(), seat)),
        [22; 4]
    );
    assert_life_and_damage_rows(&result, &expected);
}

/// CR 120.3a + CR 702.164c: toxic adds poison to the ordinary life loss.
/// CR 702.90b: infect deals poison instead of causing a life loss.
/// CR 120.4c + CR 614.6: Vorinclex doubles both poison placements.
#[test]
fn combat_logs_the_toxic_reading_but_not_an_infect_reading() {
    let db = crate::support::shared_card_db().expect("required integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 20);
    let skull = scenario.add_real_card(P0, "Bilious Skulldweller", Zone::Battlefield, db);
    let elf = scenario.add_real_card(P0, "Glistener Elf", Zone::Battlefield, db);
    let vorinclex =
        scenario.add_real_card(P0, "Vorinclex, Monstrous Raider", Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert!(runner.state().objects[&skull].has_keyword(&Keyword::Toxic(1)));
    assert!(runner.state().objects[&elf].has_keyword(&Keyword::Infect));

    runner.advance_to_combat();
    let WaitingFor::DeclareAttackers {
        player,
        valid_attacker_ids,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected declare attackers, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(valid_attacker_ids.contains(&skull) && valid_attacker_ids.contains(&elf));
    let attack = runner
        .declare_attackers(&[
            (skull, AttackTarget::Player(P1)),
            (elf, AttackTarget::Player(P1)),
        ])
        .unwrap();
    assert_eq!(attack.disposition, ActionDisposition::Applied);
    let mut results = vec![attack];
    let finished = |state: &GameState| {
        matches!(state.phase, Phase::EndCombat | Phase::PostCombatMain)
            && is_priority(state)
            && state.stack.is_empty()
    };
    for _ in 0..16 {
        if finished(runner.state()) {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareBlockers {
                player,
                valid_blocker_ids,
                ..
            } => {
                assert_eq!(*player, P1);
                assert!(valid_blocker_ids.is_empty());
                GameAction::DeclareBlockers {
                    assignments: vec![],
                }
            }
            prompt => panic!("unexpected combat prompt: {prompt:?}"),
        };
        results.push(act_applied(&mut runner, action));
    }

    assert!(finished(runner.state()), "{:?}", runner.state().waiting_for);
    assert_eq!(runner.life(P1), 19);
    assert_eq!(runner.state().players[1].poison_counters, 4);
    let mut combat = None;
    for result in &results {
        if result.events.iter().any(is_life_or_damage_event) {
            assert!(
                combat.replace(result).is_none(),
                "unexpected life, poison or damage outside the combat batch"
            );
        } else {
            assert_life_and_damage_rows(result, &[]);
        }
    }
    let combat = combat.expect("combat damage was applied");
    assert_eq!(life_changes(&combat.events), [(P1, -1, Some(19))]);
    assert_eq!(
        player_hits(&combat.events),
        [(skull, P1, 1, true), (elf, P1, 1, true)]
    );
    let relevant: Vec<_> = combat
        .events
        .iter()
        .filter(|event| {
            is_life_or_damage_event(event)
                || matches!(event, GameEvent::ReplacementApplied { source_id, event_type }
                    if *source_id == vorinclex && event_type == "AddCounter")
        })
        .collect();
    assert!(
        matches!(
            relevant.as_slice(),
            [
                GameEvent::LifeChanged { damage_source, .. },
                GameEvent::ReplacementApplied { .. },
                GameEvent::PlayerCounterChanged {
                    player: P1, counter_kind: PlayerCounterKind::Poison, delta: 2,
                },
                GameEvent::DamageDealt { .. },
                GameEvent::ReplacementApplied { .. },
                GameEvent::PlayerCounterChanged {
                    player: P1, counter_kind: PlayerCounterKind::Poison, delta: 2,
                },
                GameEvent::DamageDealt { .. },
                GameEvent::CombatDamageDealtToPlayer {
                    player_id: P1, source_amounts, total_damage: 2, ..
                },
            ] if damage_source.0 == Some(skull)
                && source_amounts.as_slice() == [(skull, 1), (elf, 1)]
        ),
        "expected the ordered life, replacement, poison, damage and aggregate events: {relevant:?}"
    );

    let poison_row = || {
        vec![
            player_name(P1),
            words(" gets "),
            LogSegment::Number(2),
            words(" poison counters"),
        ]
    };
    assert_life_and_damage_rows(
        combat,
        &[
            poison_row(),
            damage_row(
                (skull, "Bilious Skulldweller"),
                P1,
                1,
                " combat damage to ",
                total_tail(Some(20), 19),
            ),
            poison_row(),
            damage_row((elf, "Glistener Elf"), P1, 1, " combat damage to ", []),
        ],
    );
}
