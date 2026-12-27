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
//! controller's graveyard still sees the card leave (CR 603.10a). Commander owners answer
//! CR 903.9b in turn order before either object moves (CR 101.4), also about a commander that
//! is part of a merged or melded permanent (CR 903.9c).

use engine::database::card_db::CardDatabase;
use engine::game::meld::perform_meld;
use engine::game::merge::{merge_object_onto, MergeSide};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, EffectKind, ResolvedAbility, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastingVariant, PersistedGameState, WaitingFor};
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
    assert!(
        runner.state().resolution_stack.is_empty(),
        "no suspended resolution may remain: {:?}",
        runner.state().resolution_stack
    );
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

// --- Rise and commanders --------------------------------------------------

/// A two-player Commander game on P0's main phase.
fn commander_main_phase() -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Designates each card as its owner's commander (CR 903.3).
fn designate_commanders(runner: &mut GameRunner, cards: &[ObjectId]) {
    for id in cards {
        runner
            .state_mut()
            .objects
            .get_mut(id)
            .expect("the commander exists")
            .is_commander = true;
    }
}

/// Ramirez DePietro, P0's commander, on the battlefield.
fn add_ramirez(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Ramirez DePietro", 4, 3, "First strike")
        .as_legendary()
        .with_subtypes(vec!["Human", "Pirate"])
        .commander()
        .id()
}

/// P0's `murder` destroys `commander`, and its owner leaves it in the graveyard (CR 903.9a).
fn murder_commander_left_in_graveyard(
    runner: &mut GameRunner,
    murder: ObjectId,
    commander: ObjectId,
) {
    let owner = runner.state().objects[&commander].owner;
    runner.cast(murder).target_object(commander).resolve();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::CommanderZoneChoice {
            player: owner,
            commander_id: commander,
            current_zone: Zone::Graveyard,
        }
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("the owner leaves the commander in the graveyard");
    assert_resolved(runner);
    assert_eq!(zone(runner, commander), Zone::Graveyard);
}

/// The open hand-or-command-zone offer (CR 903.9b): who is asked, about which commander.
fn asked_commander(runner: &GameRunner) -> (PlayerId, ObjectId) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a commander's owner to be asked, got {:?}",
            runner.state().waiting_for
        );
    };
    (*player, candidates[0].source_id)
}

/// Answers the open offer with `destination` and returns the action's events.
fn answer_commander(runner: &mut GameRunner, destination: Zone) -> Vec<GameEvent> {
    let wanted = match destination {
        Zone::Command => "Move to command zone",
        Zone::Hand => "Put into hand",
        other => panic!("CR 903.9b offers no {other:?}"),
    };
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("no offer is open: {:?}", runner.state().waiting_for);
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.description == wanted)
        .unwrap_or_else(|| panic!("{wanted:?} is not offered: {candidates:?}"));
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the offer is answered")
        .events
}

/// Saves the game at the open prompt and reopens it.
fn round_trip(runner: &mut GameRunner) {
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the prompt serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the prompt decodes")
        .into_game_state()
        .expect("the prompt restores");
    assert_eq!(restored.waiting_for, runner.state().waiting_for);
    *runner.state_mut() = restored;
}

/// T1. CR 101.4 + CR 616.1 + CR 903.9b: Yargle, P1's commander, died to Murder and stayed
/// in the graveyard. P0's printed Rise returns it and Ramirez, P0's commander. Both owners
/// may choose the command zone. P0, the active player, chooses first although Yargle is
/// the first target, and neither card moves until both have chosen.
#[test]
fn rise_asks_commander_owners_in_apnap_order_before_moving_either() {
    for (ramirez_to, yargle_to) in [
        (Zone::Command, Zone::Command),
        (Zone::Command, Zone::Hand),
        (Zone::Hand, Zone::Command),
        (Zone::Hand, Zone::Hand),
    ] {
        let case = format!("Ramirez to {ramirez_to:?}, Yargle to {yargle_to:?}");
        let mut scenario = commander_main_phase();
        scenario.with_mana_pool(
            P0,
            mana(&[
                ManaType::Black,
                ManaType::Black,
                ManaType::Colorless,
                ManaType::Blue,
                ManaType::Black,
            ]),
        );
        let ramirez = add_ramirez(&mut scenario);
        let yargle =
            scenario.add_real_card(P1, "Yargle, Glutton of Urborg", Zone::Battlefield, db());
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
        let rise = scenario.add_real_card(P0, "Rise", Zone::Hand, db());
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
        designate_commanders(&mut runner, &[yargle]);
        murder_commander_left_in_graveyard(&mut runner, murder, yargle);

        runner
            .cast(rise)
            .modal_back_face(false)
            .target_objects(&[yargle, ramirez])
            .resolve();

        let unmoved = [
            ("Yargle has not moved", yargle, Zone::Graveyard),
            ("Ramirez has not moved", ramirez, Zone::Battlefield),
        ];
        assert_eq!(
            asked_commander(&runner),
            (P0, ramirez),
            "{case}: the active player is asked first, about Ramirez"
        );
        assert_zones(&runner, &unmoved);
        round_trip(&mut runner);
        answer_commander(&mut runner, ramirez_to);

        assert_eq!(
            asked_commander(&runner),
            (P1, yargle),
            "{case}: the nonactive player is asked second, about Yargle"
        );
        assert_zones(&runner, &unmoved);
        round_trip(&mut runner);
        answer_commander(&mut runner, yargle_to);

        assert_resolved(&runner);
        assert_zones(
            &runner,
            &[
                (case.as_str(), ramirez, ramirez_to),
                (case.as_str(), yargle, yargle_to),
                ("Rise // Fall", rise, Zone::Graveyard),
            ],
        );
        assert_eq!(in_hand(&runner, P0, ramirez), ramirez_to == Zone::Hand);
        assert_eq!(in_hand(&runner, P1, yargle), yargle_to == Zone::Hand);
    }
}

/// T2. CR 101.4c: P1 owns both returned commanders, the partners Kydele (in the graveyard)
/// and Tymna (on the battlefield), so P1 chooses which of the two choices to make first.
/// P1 takes the second target's first; neither card moves until both are made.
#[test]
fn rise_lets_one_owner_order_two_commander_choices() {
    let mut scenario = commander_main_phase();
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Black, ManaType::Black, ManaType::Colorless]),
    );
    let kydele = scenario.add_real_card(P1, "Kydele, Chosen of Kruphix", Zone::Battlefield, db());
    let tymna = scenario.add_real_card(P1, "Tymna the Weaver", Zone::Battlefield, db());
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();
    designate_commanders(&mut runner, &[kydele, tymna]);
    murder_commander_left_in_graveyard(&mut runner, murder, kydele);

    runner.cast(rise).target_objects(&[kydele, tymna]).resolve();

    let WaitingFor::ReplacementDecisionOrder { player, objects } =
        runner.state().waiting_for.clone()
    else {
        panic!(
            "P1 must be asked which choice to make first, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        (player, sorted(objects)),
        (P1, sorted(vec![kydele, tymna])),
        "P1 orders their two choices"
    );
    let unmoved = [
        ("Kydele has not moved", kydele, Zone::Graveyard),
        ("Tymna has not moved", tymna, Zone::Battlefield),
    ];
    assert_zones(&runner, &unmoved);
    round_trip(&mut runner);
    runner
        .act(GameAction::SelectCards { cards: vec![tymna] })
        .expect("P1 makes Tymna's choice first");

    assert_eq!(asked_commander(&runner), (P1, tymna));
    assert_zones(&runner, &unmoved);
    round_trip(&mut runner);
    answer_commander(&mut runner, Zone::Command);

    assert_eq!(asked_commander(&runner), (P1, kydele));
    assert_zones(&runner, &unmoved);
    round_trip(&mut runner);
    answer_commander(&mut runner, Zone::Hand);

    assert_resolved(&runner);
    assert_eq!(zone(&runner, tymna), Zone::Command);
    assert!(in_hand(&runner, P1, kydele));
}

/// Mutates P0's `rider` under P0's `host` through a cast for its mutate cost.
fn mutate_under(runner: &mut GameRunner, rider: ObjectId, host: ObjectId) {
    runner
        .cast(rider)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(host)
        .resolve();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .expect("the rider mutates under the host");
    runner.advance_until_stack_empty();
    assert_resolved(runner);
    assert_eq!(
        runner.state().objects[&host].merged_components,
        [host, rider]
    );
}

/// R7a. CR 730.3 + CR 400.3: Arcades with Gemrazer mutated underneath is one target. Both
/// of its cards go to P0's hand and the graveyard card goes to P1's.
#[test]
fn rise_returns_every_card_of_a_merged_permanent() {
    let mut scenario = main_phase(2, 42);
    scenario.with_mana_pool(
        P0,
        mana(&[ManaType::Green, ManaType::Green, ManaType::Colorless]),
    );
    let arcades = scenario.add_real_card(P0, "Arcades, the Strategist", Zone::Battlefield, db());
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();
    mutate_under(&mut runner, gemrazer, arcades);

    runner
        .cast(rise)
        .target_objects(&[bears, arcades])
        .resolve();

    assert_resolved(&runner);
    assert!(in_hand(&runner, P0, arcades));
    assert!(in_hand(&runner, P0, gemrazer));
    assert!(in_hand(&runner, P1, bears));
}

/// Both owners' choices about Yargle in P1's graveyard and a permanent of P0's that is
/// represented by `commander` and `other`, open or answered. P0, the active player, chooses
/// first, P1 second, and neither target moves until both have chosen.
fn assert_merged_commander_choices_precede_the_move(
    runner: &mut GameRunner,
    permanent: ObjectId,
    commander: ObjectId,
    other: ObjectId,
    yargle: ObjectId,
    commander_to: Zone,
    yargle_to: Zone,
) {
    let case = format!("the commander to {commander_to:?}, Yargle to {yargle_to:?}");
    let components = runner.state().objects[&permanent].merged_components.clone();
    assert_eq!(
        sorted(components.clone()),
        sorted(vec![commander, other]),
        "{case}: one permanent is represented by both cards"
    );
    for (asked, destination) in [((P0, commander), commander_to), ((P1, yargle), yargle_to)] {
        assert_eq!(asked_commander(runner), asked, "{case}");
        assert_zones(
            runner,
            &[
                ("Yargle has not moved", yargle, Zone::Graveyard),
                ("the permanent has not moved", permanent, Zone::Battlefield),
            ],
        );
        assert!(runner.state().battlefield.contains(&permanent), "{case}");
        assert_eq!(
            runner.state().objects[&permanent].merged_components,
            components,
            "{case}: the permanent is still whole"
        );
        assert!(!in_hand(runner, P0, other), "{case}: {other:?} waits too");
        round_trip(runner);
        answer_commander(runner, destination);
    }

    assert_resolved(runner);
    assert_zones(
        runner,
        &[
            (case.as_str(), commander, commander_to),
            (case.as_str(), other, Zone::Hand),
            (case.as_str(), yargle, yargle_to),
        ],
    );
    assert_eq!(in_hand(runner, P0, commander), commander_to == Zone::Hand);
    assert!(
        in_hand(runner, P0, other),
        "{case}: the other card is in P0's hand"
    );
    assert_eq!(in_hand(runner, P1, yargle), yargle_to == Zone::Hand);
}

/// The four pairs of answers the two owners can give.
const ANSWERS: [(Zone, Zone); 4] = [
    (Zone::Command, Zone::Command),
    (Zone::Command, Zone::Hand),
    (Zone::Hand, Zone::Command),
    (Zone::Hand, Zone::Hand),
];

/// R7b. CR 101.4 + CR 903.9b + CR 903.9c: P0 casts their commander Yidris and mutates
/// Gemrazer under it. P1's commander Yargle died to Murder and stayed in the graveyard. P0's
/// printed Rise returns Yargle and Yidris. The choice about Yidris belongs to one card of a
/// merged permanent, and it is still made first, before anything moves. Gemrazer goes to P0's
/// hand whatever P0 chooses.
#[test]
fn rise_asks_a_merged_commanders_owner_in_apnap_order_before_moving_either() {
    for (yidris_to, yargle_to) in ANSWERS {
        let mut scenario = commander_main_phase();
        scenario.with_mana_pool(
            P0,
            mana(&[
                // Yidris, Maelstrom Wielder
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
                // Gemrazer's mutate cost
                ManaType::Green,
                ManaType::Green,
                ManaType::Colorless,
                // Murder
                ManaType::Black,
                ManaType::Black,
                ManaType::Colorless,
                // Rise
                ManaType::Blue,
                ManaType::Black,
            ]),
        );
        let yidris = scenario.add_real_card(P0, "Yidris, Maelstrom Wielder", Zone::Command, db());
        let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
        let yargle =
            scenario.add_real_card(P1, "Yargle, Glutton of Urborg", Zone::Battlefield, db());
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
        let rise = scenario.add_real_card(P0, "Rise", Zone::Hand, db());
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
        designate_commanders(&mut runner, &[yidris, yargle]);
        runner.cast(yidris).resolve();
        assert_eq!(zone(&runner, yidris), Zone::Battlefield);
        mutate_under(&mut runner, gemrazer, yidris);
        murder_commander_left_in_graveyard(&mut runner, murder, yargle);

        runner
            .cast(rise)
            .modal_back_face(false)
            .target_objects(&[yargle, yidris])
            .resolve();

        assert_merged_commander_choices_precede_the_move(
            &mut runner,
            yidris,
            yidris,
            gemrazer,
            yargle,
            yidris_to,
            yargle_to,
        );
        assert_eq!(zone(&runner, rise), Zone::Graveyard);
    }
}

/// R7c. CR 730.2c + CR 903.9c: P0's commander Otrimi is the card underneath, so the permanent
/// Rise targets is Gemrazer and the choice is about a card that is not its target.
#[test]
fn rise_asks_about_a_commander_mutated_under_another_card() {
    for (otrimi_to, yargle_to) in ANSWERS {
        let mut scenario = commander_main_phase();
        scenario.with_mana_pool(
            P0,
            mana(&[
                ManaType::Black,
                ManaType::Green,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Black,
                ManaType::Black,
                ManaType::Colorless,
            ]),
        );
        let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Battlefield, db());
        let otrimi = scenario.add_real_card(P0, "Otrimi, the Ever-Playful", Zone::Command, db());
        let yargle =
            scenario.add_real_card(P1, "Yargle, Glutton of Urborg", Zone::Battlefield, db());
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
        let rise = add_sorcery(&mut scenario, "Rise", RISE);
        let mut runner = scenario.build();
        designate_commanders(&mut runner, &[otrimi, yargle]);
        mutate_under(&mut runner, otrimi, gemrazer);
        murder_commander_left_in_graveyard(&mut runner, murder, yargle);

        runner
            .cast(rise)
            .target_objects(&[yargle, gemrazer])
            .resolve();

        assert_merged_commander_choices_precede_the_move(
            &mut runner,
            gemrazer,
            otrimi,
            gemrazer,
            yargle,
            otrimi_to,
            yargle_to,
        );
    }
}

/// R7d. CR 712.21 + CR 903.9c: P0's commander Gisela is melded with Bruna into Brisela. The
/// meld itself is staged with `perform_meld`.
#[test]
fn rise_asks_about_a_melded_commander_before_moving_either() {
    let meld: Effect = db()
        .get_face_by_name("Gisela, the Broken Blade")
        .expect("Gisela is in the card data")
        .triggers
        .iter()
        .filter_map(|trigger| trigger.execute.as_deref())
        .find(|execute| matches!(*execute.effect, Effect::Meld { .. }))
        .map(|execute| (*execute.effect).clone())
        .expect("Gisela's end-step trigger melds");
    for (gisela_to, yargle_to) in ANSWERS {
        let mut scenario = commander_main_phase();
        scenario.with_mana_pool(
            P0,
            mana(&[ManaType::Black, ManaType::Black, ManaType::Colorless]),
        );
        let gisela =
            scenario.add_real_card(P0, "Gisela, the Broken Blade", Zone::Battlefield, db());
        let bruna = scenario.add_real_card(P0, "Bruna, the Fading Light", Zone::Battlefield, db());
        let yargle =
            scenario.add_real_card(P1, "Yargle, Glutton of Urborg", Zone::Battlefield, db());
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
        let rise = add_sorcery(&mut scenario, "Rise", RISE);
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db());
        designate_commanders(&mut runner, &[gisela, yargle]);
        perform_meld(
            runner.state_mut(),
            &ResolvedAbility::new(meld.clone(), Vec::new(), gisela, P0),
            &mut Vec::new(),
        )
        .expect("Gisela and Bruna meld");
        assert_eq!(
            runner.state().objects[&gisela].name,
            "Brisela, Voice of Nightmares"
        );
        murder_commander_left_in_graveyard(&mut runner, murder, yargle);

        runner
            .cast(rise)
            .target_objects(&[yargle, gisela])
            .resolve();

        assert_merged_commander_choices_precede_the_move(
            &mut runner,
            gisela,
            gisela,
            bruna,
            yargle,
            gisela_to,
            yargle_to,
        );
        assert_eq!(
            runner.state().objects[&gisela].name,
            "Gisela, the Broken Blade"
        );
    }
}

/// R7e. CR 800.4a: P1 is asked about the commander in their merged permanent, on top or
/// underneath, and concedes instead of answering. Their cards leave the game, and Rise goes
/// on to P2's choice.
#[test]
fn rise_goes_on_when_the_merged_commanders_owner_concedes() {
    for commander_on_top in [true, false] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_mana_pool(
            P0,
            mana(&[ManaType::Black, ManaType::Black, ManaType::Colorless]),
        );
        let arcades =
            scenario.add_real_card(P1, "Arcades, the Strategist", Zone::Battlefield, db());
        let gemrazer = scenario.add_real_card(P1, "Gemrazer", Zone::Battlefield, db());
        let yargle =
            scenario.add_real_card(P2, "Yargle, Glutton of Urborg", Zone::Battlefield, db());
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
        let rise = add_sorcery(&mut scenario, "Rise", RISE);
        let mut runner = scenario.build();
        let (host, rider) = if commander_on_top {
            (arcades, gemrazer)
        } else {
            (gemrazer, arcades)
        };
        merge_object_onto(
            runner.state_mut(),
            rider,
            host,
            MergeSide::Bottom,
            &mut Vec::new(),
        );
        runner.state_mut().battlefield.retain(|id| *id != rider);
        designate_commanders(&mut runner, &[arcades, yargle]);
        murder_commander_left_in_graveyard(&mut runner, murder, yargle);

        runner.cast(rise).target_objects(&[yargle, host]).resolve();
        assert_eq!(asked_commander(&runner), (P1, arcades));
        engine::game::engine::apply(
            runner.state_mut(),
            P1,
            GameAction::Concede { player_id: P1 },
        )
        .expect("a player may concede at any time");

        assert_eq!(asked_commander(&runner), (P2, yargle));
        assert_eq!(zone(&runner, yargle), Zone::Graveyard);
        round_trip(&mut runner);
        answer_commander(&mut runner, Zone::Hand);

        assert_resolved(&runner);
        assert!(in_hand(&runner, P2, yargle));
        for id in [arcades, gemrazer] {
            assert!(
                !runner.state().battlefield.contains(&id) && !in_hand(&runner, P1, id),
                "commander_on_top={commander_on_top}: {id:?} left the game with P1"
            );
        }
        assert_eq!(zone(&runner, rise), Zone::Graveyard);
    }
}

/// T4. CR 101.4 + CR 608.2f: only Ramirez has a choice to wait for, and the ordinary
/// graveyard card waits with it.
#[test]
fn rise_moves_nothing_while_a_commander_choice_is_open() {
    let mut scenario = commander_main_phase();
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let ramirez = add_ramirez(&mut scenario);
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();

    runner
        .cast(rise)
        .target_objects(&[bears, ramirez])
        .resolve();

    assert_eq!(asked_commander(&runner), (P0, ramirez));
    assert_zones(
        &runner,
        &[
            (
                "Grizzly Bears waits for Ramirez's choice",
                bears,
                Zone::Graveyard,
            ),
            ("Ramirez has not moved", ramirez, Zone::Battlefield),
        ],
    );
    round_trip(&mut runner);
    answer_commander(&mut runner, Zone::Hand);

    assert_resolved(&runner);
    assert!(in_hand(&runner, P1, bears));
    assert!(in_hand(&runner, P0, ramirez));
}

/// R6. CR 603.10a: R5 with a pause. Syr Konrad, the Grim is P1's commander and P1 keeps
/// him in hand; he still sees the creature card leave P1's graveyard, once.
#[test]
fn rise_returned_watcher_sees_the_graveyard_card_leave_after_a_choice() {
    let mut scenario = commander_main_phase();
    let konrad = scenario.add_real_card(P1, "Syr Konrad, the Grim", Zone::Battlefield, db());
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let rise = add_sorcery(&mut scenario, "Rise", RISE);
    let mut runner = scenario.build();
    designate_commanders(&mut runner, &[konrad]);
    let life = runner.life(P0);

    let outcome = runner.cast(rise).target_objects(&[bears, konrad]).resolve();
    let mut events = outcome.events().to_vec();
    assert_eq!(asked_commander(&runner), (P1, konrad));
    events.extend(answer_commander(&mut runner, Zone::Hand));
    while !runner.state().stack.is_empty() {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes")
                .events,
        );
    }

    assert_resolved(&runner);
    assert!(
        in_hand(&runner, P1, bears) && in_hand(&runner, P1, konrad),
        "reach-guard: both targets were returned"
    );
    assert_eq!(
        damage_by(&events, konrad),
        [(TargetRef::Player(P0), 1)],
        "one creature card left P1's graveyard"
    );
    assert_eq!(runner.life(P0), life - 1);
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
