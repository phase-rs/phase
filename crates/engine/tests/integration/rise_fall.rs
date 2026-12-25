//! Rise // Fall, and Nebuchadnezzar, the other printed card that discards "all" or "each"
//! card "revealed this way". Verbatim Oracle text is in the constants below.
//!
//! **Fall** (CR 701.20a + CR 608.2c): "discards each nonland card revealed this way"
//! discards exactly the cards this resolution's reveal showed that match the noun, never
//! another card of that hand and never a card an earlier resolution revealed.
//!
//! **Rise** (CR 601.2c + CR 608.2b): one "return" with two targets, a creature card in a
//! graveyard and a creature on the battlefield. Each is checked on its own at resolution,
//! each goes to its owner's hand (CR 400.3), and a returned creature that watches its
//! controller's graveyard still sees the card leave (CR 603.10a).

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const RISE: &str = "Return target creature card from a graveyard and target creature on the battlefield to their owners' hands.";
const FALL: &str = "Target player reveals two cards at random from their hand, then discards each nonland card revealed this way.";
const NEBUCHADNEZZAR: &str = "{X}, {T}: Choose a card name. Target opponent reveals X cards at random from their hand. Then that player discards all cards with that name revealed this way. Activate only during your turn.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn main_phase(players: u8, seed: u64) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, seed);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn mana(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

/// A sorcery in P0's hand parsed from its Oracle text, with no mana cost to pay.
fn add_sorcery(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![],
        })
        .id()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_zones(runner: &GameRunner, expected: &[(&str, ObjectId, Zone)]) {
    for (label, id, zone_expected) in expected {
        assert_eq!(zone(runner, *id), *zone_expected, "{label}");
    }
}

fn in_hand(runner: &GameRunner, player: PlayerId, id: ObjectId) -> bool {
    runner.state().players[player.0 as usize].hand.contains(&id)
}

/// The spell or ability finished resolving: no unanswered prompt (in particular no
/// `DiscardChoice`) and nothing left on the stack.
fn assert_resolved(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the resolution must finish without a prompt, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
}

/// Every card `player` revealed, in event order.
fn revealed(events: &[GameEvent], player: PlayerId) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player: revealer,
                card_ids,
                ..
            } if *revealer == player => Some(card_ids.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Every card a `Discarded` event names, in event order.
fn discarded(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Discarded { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// The discard instruction itself resolved (not a gap): its completion marker was
/// published.
fn discard_resolved(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Discard,
                ..
            }
        )
    })
}

/// The objects moved from the battlefield or a graveyard to a hand, in event order.
fn returned_to_hand(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield | Zone::Graveyard),
                to: Zone::Hand,
                ..
            } => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// Sorted copy, for order-insensitive set comparisons.
fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

/// The damage `source` dealt, one entry per event.
fn damage_by(events: &[GameEvent], source: ObjectId) -> Vec<(TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } if *source_id == source => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

// --- Fall -----------------------------------------------------------------

/// F1. CR 701.20a + CR 701.9a + CR 608.2c: P1 holds four nonland cards and reveals two;
/// exactly those two are discarded. The two unrevealed nonland cards stay, and so do the
/// nonland cards of the caster and of a third player.
#[test]
fn fall_discards_exactly_the_revealed_nonland_cards() {
    let mut scenario = main_phase(3, 41);
    let hand = [
        scenario
            .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
            .id(),
        scenario.add_creature_to_hand(P1, "Hill Giant", 3, 3).id(),
        scenario.add_spell_to_hand(P1, "Opt", true).id(),
        scenario.add_spell_to_hand(P1, "Shock", true).id(),
    ];
    let casters_card = scenario.add_creature_to_hand(P0, "Hill Giant", 3, 3).id();
    let third_card = scenario
        .add_creature_to_hand(P2, "Grizzly Bears", 2, 2)
        .id();
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();

    let outcome = runner.cast(fall).target_player(P1).resolve();

    assert_resolved(&runner);
    let shown = revealed(outcome.events(), P1);
    assert_eq!(shown.len(), 2, "P1 reveals two cards");
    assert_eq!(
        sorted(discarded(outcome.events())),
        sorted(shown.clone()),
        "exactly the revealed cards are discarded"
    );
    for id in hand {
        let expected = if shown.contains(&id) {
            Zone::Graveyard
        } else {
            Zone::Hand
        };
        assert_eq!(zone(&runner, id), expected, "P1's card {id:?}");
    }
    assert_zones(
        &runner,
        &[
            ("caster's nonland card", casters_card, Zone::Hand),
            ("third player's nonland card", third_card, Zone::Hand),
        ],
    );
}

/// F2. CR 608.2c: a revealed land stays in hand. The reveal is random, so the rule is
/// checked over many seeds; the guards after the loop prove that both a mixed and an
/// all-nonland reveal occurred.
#[test]
fn fall_keeps_revealed_lands() {
    let (mut mixed, mut all_nonland) = (0, 0);
    for seed in 0..32 {
        let mut scenario = main_phase(2, seed);
        let lands =
            ["Forest", "Island", "Swamp"].map(|name| scenario.add_land_to_hand(P1, name).id());
        let nonlands =
            ["Opt", "Shock", "Murder"].map(|name| scenario.add_spell_to_hand(P1, name, true).id());
        let fall = add_sorcery(&mut scenario, "Fall", FALL);
        let mut runner = scenario.build();

        let outcome = runner.cast(fall).target_player(P1).resolve();

        assert_resolved(&runner);
        let shown = revealed(outcome.events(), P1);
        assert_eq!(shown.len(), 2, "seed {seed}: P1 reveals two cards");
        let shown_nonland: Vec<_> = shown
            .iter()
            .copied()
            .filter(|id| nonlands.contains(id))
            .collect();
        match shown_nonland.len() {
            1 => mixed += 1,
            2 => all_nonland += 1,
            _ => {}
        }
        assert_eq!(
            sorted(discarded(outcome.events())),
            sorted(shown_nonland.clone()),
            "seed {seed}: exactly the revealed nonland cards are discarded"
        );
        for id in lands.into_iter().chain(nonlands) {
            let expected = if shown_nonland.contains(&id) {
                Zone::Graveyard
            } else {
                Zone::Hand
            };
            assert_eq!(zone(&runner, id), expected, "seed {seed}: card {id:?}");
        }
    }
    assert!(mixed > 0, "reach-guard: a land and a nonland were revealed");
    assert!(all_nonland > 0, "reach-guard: two nonlands were revealed");
}

/// F3. CR 608.2c: a reveal of two lands discards nothing, and the discard instruction
/// still resolves without a prompt.
#[test]
fn fall_revealing_only_lands_discards_nothing() {
    let mut scenario = main_phase(2, 42);
    let lands = ["Forest", "Island", "Swamp"].map(|name| scenario.add_land_to_hand(P1, name).id());
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();

    let outcome = runner.cast(fall).target_player(P1).resolve();

    assert_resolved(&runner);
    assert_eq!(
        revealed(outcome.events(), P1).len(),
        2,
        "reach-guard: P1 revealed two cards"
    );
    assert!(
        discard_resolved(outcome.events()),
        "reach-guard: the discard instruction resolved"
    );
    assert!(discarded(outcome.events()).is_empty());
    for id in lands {
        assert_eq!(zone(&runner, id), Zone::Hand);
    }
}

/// F4. CR 609.3: a player with fewer than two cards reveals what they have.
#[test]
fn fall_against_a_hand_smaller_than_two() {
    // (a) One nonland card: revealed and discarded.
    let mut scenario = main_phase(2, 42);
    let shock = scenario.add_spell_to_hand(P1, "Shock", true).id();
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();
    let outcome = runner.cast(fall).target_player(P1).resolve();
    assert_resolved(&runner);
    assert_eq!(revealed(outcome.events(), P1), [shock]);
    assert_eq!(discarded(outcome.events()), [shock]);
    assert_eq!(zone(&runner, shock), Zone::Graveyard);

    // (b) One land: revealed and kept.
    let mut scenario = main_phase(2, 42);
    let forest = scenario.add_land_to_hand(P1, "Forest").id();
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();
    let outcome = runner.cast(fall).target_player(P1).resolve();
    assert_resolved(&runner);
    assert_eq!(revealed(outcome.events(), P1), [forest]);
    assert!(discard_resolved(outcome.events()));
    assert!(discarded(outcome.events()).is_empty());
    assert_eq!(zone(&runner, forest), Zone::Hand);

    // (c) An empty hand: nothing to reveal, and the spell still resolves.
    let mut scenario = main_phase(2, 42);
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();
    let outcome = runner.cast(fall).target_player(P1).resolve();
    assert_resolved(&runner);
    assert!(revealed(outcome.events(), P1).is_empty());
    assert!(discard_resolved(outcome.events()));
    assert!(discarded(outcome.events()).is_empty());
    assert_eq!(zone(&runner, fall), Zone::Graveyard);
}

/// F5. CR 608.2f: the revealed cards are discarded simultaneously, so Magmakin
/// Artillerist ("Whenever you discard one or more cards, this creature deals that much
/// damage to each opponent") triggers once and deals 2, not twice for 1.
#[test]
fn fall_discards_are_one_occurrence() {
    let mut scenario = main_phase(2, 42);
    let magmakin = scenario.add_real_card(P1, "Magmakin Artillerist", Zone::Battlefield, db());
    let hand = ["Opt", "Shock"].map(|name| scenario.add_spell_to_hand(P1, name, true).id());
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();

    let outcome = runner.cast(fall).target_player(P1).resolve();

    assert_resolved(&runner);
    assert_eq!(
        sorted(discarded(outcome.events())),
        sorted(hand.to_vec()),
        "reach-guard: both cards were discarded"
    );
    assert_eq!(
        damage_by(outcome.events(), magmakin),
        [(TargetRef::Player(P0), 2)]
    );
    assert_eq!(runner.life(P0), 18);
}

/// F6. CR 608.2c: "revealed this way" names the cards this resolution's reveal showed.
/// P0's Fall first makes P1 reveal both of their Forests and discard neither. P0 then
/// activates Nebuchadnezzar and names Forest: only the Forest that ability reveals is
/// discarded (X = 1), and none is when it reveals nothing (X = 0), although the older
/// reveal named both cards and both are still in hand.
#[test]
fn revealed_this_way_never_reads_an_earlier_reveal() {
    for x in [1, 0] {
        let mut scenario = main_phase(2, 42);
        scenario.with_mana_pool(P0, mana(&[ManaType::Colorless]));
        let nebuchadnezzar = scenario
            .add_creature_from_oracle(P0, "Nebuchadnezzar", 3, 3, NEBUCHADNEZZAR)
            .id();
        let forests = ["Forest", "Forest"].map(|name| scenario.add_land_to_hand(P1, name).id());
        let fall = add_sorcery(&mut scenario, "Fall", FALL);
        let mut runner = scenario.build();
        runner.state_mut().all_card_names = ["Forest", "Shock"].map(String::from).into();

        let earlier = runner.cast(fall).target_player(P1).resolve();
        assert_resolved(&runner);
        assert_eq!(
            sorted(revealed(earlier.events(), P1)),
            sorted(forests.to_vec()),
            "reach-guard: Fall revealed both Forests"
        );
        assert!(
            discarded(earlier.events()).is_empty(),
            "Fall keeps the lands"
        );

        let outcome = runner
            .activate(nebuchadnezzar, 0)
            .x(x)
            .target_player(P1)
            .choose_option("Forest")
            .resolve();

        assert_resolved(&runner);
        assert!(
            outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::CardNamed { player_id, name, .. }
                    if *player_id == P0 && name == "Forest"
            )),
            "X = {x}: reach-guard: Forest was named"
        );
        assert!(
            discard_resolved(outcome.events()),
            "X = {x}: reach-guard: the discard instruction resolved"
        );
        let shown = revealed(outcome.events(), P1);
        assert_eq!(shown.len(), x as usize, "X = {x}: X cards are revealed");
        assert_eq!(
            discarded(outcome.events()),
            shown,
            "X = {x}: only the cards this ability revealed are discarded"
        );
        for id in forests {
            let expected = if shown.contains(&id) {
                Zone::Graveyard
            } else {
                Zone::Hand
            };
            assert_eq!(zone(&runner, id), expected, "X = {x}: Forest {id:?}");
        }
    }
}

/// Answers P1's open Library of Leng offer, taking the library or declining it, and
/// returns the action's events.
fn answer_library_of_leng(runner: &mut GameRunner, take_library: bool) -> Vec<GameEvent> {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Library of Leng's offer, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "Library of Leng's controller chooses");
    let index = candidates
        .iter()
        .position(|candidate| (candidate.description != "Decline") == take_library)
        .expect("Library of Leng offers both options");
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the offer is answered")
        .events
}

/// F7. CR 614.1a + CR 614.6 + CR 701.9a: Library of Leng applies to each card of the one
/// discard. P1 puts the first card on top of their library and declines for the second;
/// both cards were discarded and the instruction finishes.
#[test]
fn fall_offers_library_of_leng_for_each_card() {
    let mut scenario = main_phase(2, 42);
    scenario.add_real_card(P1, "Library of Leng", Zone::Battlefield, db());
    let hand = ["Shock", "Opt"].map(|name| scenario.add_spell_to_hand(P1, name, true).id());
    let fall = add_sorcery(&mut scenario, "Fall", FALL);
    let mut runner = scenario.build();

    let outcome = runner.cast(fall).target_player(P1).resolve();
    assert_eq!(
        sorted(revealed(outcome.events(), P1)),
        sorted(hand.to_vec()),
        "reach-guard: both cards were revealed"
    );
    assert!(
        discarded(outcome.events()).is_empty(),
        "nothing is discarded before the first offer is answered"
    );

    let first = discarded(&answer_library_of_leng(&mut runner, true));
    let second = discarded(&answer_library_of_leng(&mut runner, false));

    assert_resolved(&runner);
    assert!(runner.state().pending_discard_batch.is_none());
    let ([first], [second]) = (first.as_slice(), second.as_slice()) else {
        panic!("each answer discards one card: {first:?}, {second:?}");
    };
    assert_eq!(
        sorted(vec![*first, *second]),
        sorted(hand.to_vec()),
        "both cards were discarded"
    );
    assert_eq!(zone(&runner, *first), Zone::Library);
    assert_eq!(
        runner.state().players[1].library.front(),
        Some(first),
        "the first card is on top of P1's library"
    );
    assert_eq!(zone(&runner, *second), Zone::Graveyard);
}

// --- Nebuchadnezzar -------------------------------------------------------

/// N1. CR 608.2c + CR 201.4: P1 holds three Shocks and one Opt and reveals two of the
/// four. Only the revealed Shocks are discarded: an unrevealed Shock has the chosen name
/// but was not revealed, and Opt does not have the name.
#[test]
fn nebuchadnezzar_discards_only_revealed_cards_with_the_name() {
    let mut scenario = main_phase(2, 42);
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless, ManaType::Colorless]));
    let nebuchadnezzar = scenario
        .add_creature_from_oracle(P0, "Nebuchadnezzar", 3, 3, NEBUCHADNEZZAR)
        .id();
    let shocks =
        ["Shock", "Shock", "Shock"].map(|name| scenario.add_spell_to_hand(P1, name, true).id());
    let opt = scenario.add_spell_to_hand(P1, "Opt", true).id();
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = ["Opt", "Shock"].map(String::from).into();

    let outcome = runner
        .activate(nebuchadnezzar, 0)
        .x(2)
        .target_player(P1)
        .choose_option("Shock")
        .resolve();

    assert_resolved(&runner);
    let shown = revealed(outcome.events(), P1);
    assert_eq!(shown.len(), 2, "P1 reveals X cards");
    let shown_shocks: Vec<_> = shown.into_iter().filter(|id| shocks.contains(id)).collect();
    assert!(
        !shown_shocks.is_empty(),
        "reach-guard: only one of the four cards is not a Shock"
    );
    assert_eq!(
        sorted(discarded(outcome.events())),
        sorted(shown_shocks.clone()),
        "exactly the revealed Shocks are discarded"
    );
    for id in shocks {
        let expected = if shown_shocks.contains(&id) {
            Zone::Graveyard
        } else {
            Zone::Hand
        };
        assert_eq!(zone(&runner, id), expected, "Shock {id:?}");
    }
    assert_eq!(zone(&runner, opt), Zone::Hand);
}

// --- Rise -----------------------------------------------------------------

/// R1. CR 400.3 + CR 108.3: both objects go to their owner's hand. The battlefield target
/// is owned by P1 and controlled by P0, so a return to the controller's hand would show.
#[test]
fn rise_returns_both_targets_to_their_owners_hands() {
    let mut scenario = main_phase(2, 42);
    let card = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let decoy = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let creature = scenario
        .add_creature(P1, "Walking Corpse", 2, 2)
        .controlled_by(P0)
        .id();
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();

    let outcome = runner
        .cast(rise)
        .target_objects(&[card, creature])
        .resolve();

    assert_resolved(&runner);
    assert_eq!(
        sorted(returned_to_hand(outcome.events())),
        sorted(vec![card, creature])
    );
    for id in [card, creature] {
        assert!(in_hand(&runner, P1, id), "{id:?} is in its owner's hand");
        assert!(!in_hand(&runner, P0, id), "{id:?} is not in P0's hand");
    }
    assert_eq!(
        zone(&runner, decoy),
        Zone::Graveyard,
        "an untargeted creature card stays"
    );
}

/// R2. CR 608.2b (Aether Tradewinds ruling): Cremate exiles the graveyard target in
/// response. The battlefield target is still returned, and no other creature card is
/// returned in the exiled card's place.
#[test]
fn rise_returns_the_creature_when_the_graveyard_target_is_illegal() {
    let mut scenario = main_phase(2, 42);
    scenario.with_mana_pool(P0, mana(&[ManaType::Black]));
    // Cremate draws a card.
    scenario.with_library_top(P0, &["Island"]);
    let card = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let decoy = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let creature = scenario.add_creature(P1, "Walking Corpse", 2, 2).id();
    let cremate = scenario.add_real_card(P0, "Cremate", Zone::Hand, db());
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();

    runner.cast(rise).target_objects(&[card, creature]).commit();
    let outcome = runner.cast(cremate).target_object(card).resolve();

    assert_resolved(&runner);
    assert_eq!(returned_to_hand(outcome.events()), [creature]);
    assert!(in_hand(&runner, P1, creature));
    assert_zones(
        &runner,
        &[
            ("the exiled target", card, Zone::Exile),
            ("another creature card", decoy, Zone::Graveyard),
        ],
    );
}

/// R3. CR 608.2b: Murder destroys the battlefield target in response. The graveyard card
/// is still returned; the destroyed creature is not returned from the graveyard it went
/// to, and no other creature is returned in its place.
#[test]
fn rise_returns_the_card_when_the_battlefield_target_is_illegal() {
    let mut scenario = main_phase(2, 42);
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Black, ManaType::Colorless]),
    );
    let card = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let creature = scenario.add_creature(P1, "Walking Corpse", 2, 2).id();
    let decoy = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();

    runner.cast(rise).target_objects(&[card, creature]).commit();
    let outcome = runner.cast(murder).target_object(creature).resolve();

    assert_resolved(&runner);
    assert_eq!(
        returned_to_hand(outcome.events()),
        [card],
        "only the graveyard card is returned"
    );
    assert!(in_hand(&runner, P1, card));
    assert_zones(
        &runner,
        &[
            ("the destroyed target", creature, Zone::Graveyard),
            ("an untargeted creature", decoy, Zone::Battlefield),
        ],
    );
}

/// R4. CR 111.7: a returned token ceases to exist, so it ends in no hand.
#[test]
fn rise_returning_a_token_leaves_it_in_no_hand() {
    let mut scenario = main_phase(2, 42);
    let card = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let token = scenario
        .add_creature(P1, "Goblin", 1, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&token)
        .expect("the token exists")
        .is_token = true;

    let outcome = runner.cast(rise).target_objects(&[card, token]).resolve();

    assert_resolved(&runner);
    assert!(
        returned_to_hand(outcome.events()).contains(&token),
        "reach-guard: the token was returned"
    );
    assert!(!runner.state().battlefield.contains(&token));
    for player in [P0, P1] {
        assert!(!in_hand(&runner, player, token), "{player:?}");
    }
    assert!(in_hand(&runner, P1, card));
}

/// P0 casts Rise at a creature card in `graveyard_owner`'s graveyard and at P1's
/// `watcher_name`. Returns the damage the watcher dealt and P0's life total.
fn rise_with_a_returned_watcher(
    watcher_name: &str,
    graveyard_owner: PlayerId,
) -> (Vec<(TargetRef, u32)>, i32) {
    let mut scenario = main_phase(2, 42);
    let watcher = scenario.add_real_card(P1, watcher_name, Zone::Battlefield, db());
    let card = scenario
        .add_creature_to_graveyard(graveyard_owner, "Grizzly Bears", 2, 2)
        .id();
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();

    let outcome = runner.cast(rise).target_objects(&[card, watcher]).resolve();

    assert_resolved(&runner);
    assert!(
        in_hand(&runner, graveyard_owner, card) && in_hand(&runner, P1, watcher),
        "{watcher_name}: reach-guard: both targets were returned"
    );
    (damage_by(outcome.events(), watcher), runner.life(P0))
}

/// R5. CR 603.10a: a watcher returned together with the graveyard card still sees that
/// card leave its owner's graveyard, once. Fuming Effigy triggers "whenever one or more
/// cards leave your graveyard", Syr Konrad, the Grim whenever "a creature card leaves your
/// graveyard"; each deals 1 damage to each opponent. Control: a card leaving another
/// player's graveyard triggers neither.
#[test]
fn rise_returned_watcher_sees_the_graveyard_card_leave() {
    for watcher_name in ["Fuming Effigy", "Syr Konrad, the Grim"] {
        assert_eq!(
            rise_with_a_returned_watcher(watcher_name, P1),
            (vec![(TargetRef::Player(P0), 1)], 19),
            "{watcher_name}: the card leaves its controller's graveyard"
        );
        assert_eq!(
            rise_with_a_returned_watcher(watcher_name, P0),
            (vec![], 20),
            "{watcher_name}: the card leaves another player's graveyard"
        );
    }
}

// --- The printed split card -----------------------------------------------

/// C1. CR 709.3: either half of the real Rise // Fall can be cast from hand.
#[test]
fn either_half_of_the_printed_card_can_be_cast() {
    // Rise, the front half.
    let mut scenario = main_phase(2, 42);
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue, ManaType::Black]));
    let split = scenario.add_real_card(P0, "Rise", Zone::Hand, db());
    let card = scenario.add_real_card(P1, "Grizzly Bears", Zone::Graveyard, db());
    let creature = scenario.add_real_card(P1, "Walking Corpse", Zone::Battlefield, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    runner
        .cast(split)
        .modal_back_face(false)
        .target_objects(&[card, creature])
        .resolve();
    assert_resolved(&runner);
    assert!(in_hand(&runner, P1, card));
    assert!(in_hand(&runner, P1, creature));
    assert_eq!(zone(&runner, split), Zone::Graveyard);

    // Fall, the back half.
    let mut scenario = main_phase(2, 42);
    scenario.with_mana_pool(P0, mana(&[ManaType::Black, ManaType::Red]));
    let split = scenario.add_real_card(P0, "Rise", Zone::Hand, db());
    let shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db());
    let forest = scenario.add_real_card(P1, "Forest", Zone::Hand, db());
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
    let outcome = runner
        .cast(split)
        .modal_back_face(true)
        .target_player(P1)
        .resolve();
    assert_resolved(&runner);
    assert_eq!(
        sorted(revealed(outcome.events(), P1)),
        sorted(vec![shock, forest])
    );
    assert_eq!(discarded(outcome.events()), [shock]);
    assert_zones(
        &runner,
        &[
            ("the revealed nonland card", shock, Zone::Graveyard),
            ("the revealed land", forest, Zone::Hand),
            ("Rise // Fall", split, Zone::Graveyard),
        ],
    );
}
