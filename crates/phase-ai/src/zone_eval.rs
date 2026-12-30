use engine::game::combat;
use engine::game::mana_abilities;
use engine::game::players;
use engine::types::card_type::CoreType;
use engine::types::game_state::GameState;
use engine::types::keywords::Keyword;
use engine::types::player::PlayerId;

use crate::deck_profile::DeckArchetype;

/// Zone-quality weights tuned per archetype.
///
/// `pub(crate)` so `eval`'s mana-development floor test can recompute the true
/// land-drop cost from the live weight table rather than from literals.
pub(crate) struct ZoneWeights {
    pub(crate) hand_card_base: f64,
    pub(crate) castable_bonus: f64,
    graveyard_base: f64,
    recursion_bonus: f64,
}

impl ZoneWeights {
    pub(crate) fn for_archetype(archetype: DeckArchetype) -> Self {
        match archetype {
            DeckArchetype::Aggro => Self {
                hand_card_base: 0.3,
                castable_bonus: 0.4,
                graveyard_base: 0.05,
                recursion_bonus: 0.1,
            },
            DeckArchetype::Midrange => Self {
                hand_card_base: 0.4,
                castable_bonus: 0.3,
                graveyard_base: 0.1,
                recursion_bonus: 0.2,
            },
            DeckArchetype::Control => Self {
                hand_card_base: 0.6,
                castable_bonus: 0.2,
                graveyard_base: 0.15,
                recursion_bonus: 0.3,
            },
            DeckArchetype::Combo => Self {
                hand_card_base: 0.5,
                castable_bonus: 0.3,
                graveyard_base: 0.2,
                recursion_bonus: 0.4,
            },
            DeckArchetype::Ramp => Self {
                hand_card_base: 0.4,
                castable_bonus: 0.3,
                graveyard_base: 0.1,
                recursion_bonus: 0.2,
            },
        }
    }
}

/// Compute zone-quality differential between `player` and their strongest opponent.
///
/// Returns the player's (hand quality + graveyard value) minus the best opponent's
/// equivalent, using archetype-tuned weights. Positive means the player has better
/// zone quality.
pub fn zone_bonus(state: &GameState, player: PlayerId, archetype: DeckArchetype) -> f64 {
    let weights = ZoneWeights::for_archetype(archetype);
    let my_score = player_zone_score(state, player, &weights);
    let opponents = players::opponents(state, player);
    if opponents.is_empty() {
        return my_score;
    }
    let max_opp = opponents
        .iter()
        .map(|&opp| player_zone_score(state, opp, &weights))
        .fold(f64::NEG_INFINITY, f64::max);
    my_score - max_opp
}

/// Raw zone score for a single player (hand quality + graveyard value).
fn player_zone_score(state: &GameState, player: PlayerId, weights: &ZoneWeights) -> f64 {
    let available = available_mana(state, player);
    hand_quality(state, player, available, weights) + graveyard_value(state, player, weights)
}

/// Evaluate hand quality: each card gets a base value plus a bonus if castable this turn.
fn hand_quality(
    state: &GameState,
    player: PlayerId,
    available_mana: u32,
    weights: &ZoneWeights,
) -> f64 {
    state.players[player.0 as usize]
        .hand
        .iter()
        .filter_map(|&oid| state.objects.get(&oid))
        .map(|obj| {
            let base = weights.hand_card_base;
            let castable = if obj.mana_cost.mana_value() <= available_mana {
                weights.castable_bonus
            } else {
                0.0
            };
            base + castable
        })
        .sum()
}

/// Evaluate graveyard value: each card gets a base value, recursion-capable cards get a bonus.
///
/// CR 404.1 + CR 400.1: a player's graveyard is the zone `graveyard_of` resolves, so a shared
/// graveyard is every seat's.
fn graveyard_value(state: &GameState, player: PlayerId, weights: &ZoneWeights) -> f64 {
    state
        .graveyard_of(player)
        .iter()
        .filter_map(|&oid| state.objects.get(&oid))
        .map(|obj| {
            let base = weights.graveyard_base;
            let recursion = if has_recursion_keyword(state, obj) {
                weights.recursion_bonus
            } else {
                0.0
            };
            base + recursion
        })
        .sum()
}

/// Check if a game object has any graveyard-recursion keyword.
pub(crate) fn has_recursion_keyword(
    state: &GameState,
    obj: &engine::game::game_object::GameObject,
) -> bool {
    engine::game::keywords::keywords_with_split_half(state, obj).any(is_graveyard_recursion_keyword)
}

/// A keyword that lets its card be cast from a graveyard, or activated there to return it or a
/// token copy of it, however the card got there: CR 702.34a flashback, CR 702.138a escape,
/// CR 702.84a unearth, CR 702.180a harmonize, CR 702.81a retrace, CR 702.133a jump-start,
/// CR 702.146a disturb, CR 702.127a aftermath, CR 702.128a embalm, CR 702.129a eternalize,
/// CR 702.141a encore, CR 702.196a beam me up.
pub(crate) fn is_graveyard_recursion_keyword(kw: &Keyword) -> bool {
    matches!(
        kw,
        Keyword::Flashback(_)
            | Keyword::Escape(_)
            | Keyword::Unearth(_)
            | Keyword::Harmonize(_)
            | Keyword::Retrace
            | Keyword::JumpStart
            | Keyword::Disturb(_)
            | Keyword::Aftermath
            | Keyword::Embalm(_)
            | Keyword::Eternalize(_)
            | Keyword::Encore(_)
            | Keyword::BeamMeUp(_)
    )
}

#[cfg(test)]
pub(crate) const PRINTED_BEAM_ME_UP_CARDS: [&str; 10] = [
    "Adversary by Algorithm",
    "Boarding Action",
    "Energize",
    "Federation Resupply",
    "Final Frontier",
    "Open Communications",
    "Pattern Buffer Preservation",
    "Pure Energy",
    "There's Coffee in that Nebula",
    "Transporter Malfunction",
];

/// CR 106.1 + CR 605.1a + CR 701.21: a permanent that is part of `player`'s
/// standing manabase — a land, or any permanent carrying at least one
/// *renewable* mana ability (mana rocks, mana creatures).
///
/// **Intrinsic**: deliberately ignores tapped state, summoning sickness, and
/// activation gating. This is a *development* predicate and must not collapse
/// when the player taps out — its delta on a tap-out event is exactly zero, which
/// is why it does not compete with [`available_mana`].
///
/// **Renewable**: one-shot self-sacrificing sources (Treasure, Gold, Lotus Petal)
/// are excluded via [`mana_abilities::is_renewable_mana_ability`]. Counting them
/// would price cracking a Treasure at a full source's worth, forever.
/// [`available_mana`] counts them and is correct to — availability and
/// development are different questions and must not share a predicate.
///
/// **Naming collision — do NOT compose this with
/// `search::object_has_no_development_source`.** Despite the shared phrase the two
/// are near-opposites, not complements. That helper asks "is this permanent inert
/// for the large-board pass shortcut?" and answers **true** for a permanent whose
/// abilities are *all* mana abilities — so a Sol Ring "has no development source"
/// there while being an intrinsic mana source here. Treating one as `!` of the
/// other silently inverts the pass shortcut.
pub(crate) fn is_intrinsic_mana_source(obj: &engine::game::game_object::GameObject) -> bool {
    obj.card_types.core_types.contains(&CoreType::Land)
        || obj
            .abilities
            .iter()
            .any(mana_abilities::is_renewable_mana_ability)
}

/// Count untapped mana sources controlled by the player plus mana already in their pool.
/// Includes lands and non-land permanents with mana abilities (dorks, mana rocks).
/// CR 302.6: Creatures with summoning sickness cannot activate tap abilities,
/// so sick non-land mana dorks are excluded.
pub(crate) fn available_mana(state: &GameState, player: PlayerId) -> u32 {
    let untapped_mana_sources = state
        .battlefield
        .iter()
        .filter(|&&id| {
            state.objects.get(&id).is_some_and(|obj| {
                obj.controller == player
                    && !obj.tapped
                    && (obj.card_types.core_types.contains(&CoreType::Land)
                        || (!combat::has_summoning_sickness(obj)
                            // CR 701.10f: a pool doubling is a mana ability but adds no mana by itself.
                            && obj.abilities.iter().any(mana_abilities::is_mana_source_ability)))
            })
        })
        .count();
    let pool_mana = state.players[player.0 as usize].mana_pool.total();
    (untapped_mana_sources + pool_mana) as u32
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use engine::game::zones::create_object;
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, DoubleTarget, Effect, TargetFilter,
    };
    use engine::types::identifiers::CardId;
    use engine::types::mana::ManaCost;
    use engine::types::zones::Zone;

    fn make_state() -> GameState {
        GameState::new_two_player(42)
    }

    #[test]
    fn castable_cards_worth_more() {
        let mut state = make_state();
        // Add 2 untapped lands → 2 available mana
        for i in 0..2 {
            let id = create_object(
                &mut state,
                CardId(100 + i),
                PlayerId(0),
                "Forest".to_string(),
                Zone::Battlefield,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Land);
            obj.controller = PlayerId(0);
        }

        // Hand with a 2-drop (castable)
        let cheap_id = create_object(
            &mut state,
            CardId(200),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Hand,
        );
        state.objects.get_mut(&cheap_id).unwrap().mana_cost = ManaCost::generic(2);

        let score_cheap = zone_bonus(&state, PlayerId(0), DeckArchetype::Midrange);

        // Replace with a 5-drop (not castable)
        state.objects.get_mut(&cheap_id).unwrap().mana_cost = ManaCost::generic(5);
        let score_expensive = zone_bonus(&state, PlayerId(0), DeckArchetype::Midrange);

        assert!(
            score_cheap > score_expensive,
            "Castable card should score higher: {score_cheap} > {score_expensive}"
        );
    }

    #[test]
    fn graveyard_flashback_bonus() {
        let mut state = make_state();

        // Card in graveyard without recursion
        let plain_id = create_object(
            &mut state,
            CardId(300),
            PlayerId(0),
            "Bolt".to_string(),
            Zone::Graveyard,
        );
        let score_plain = zone_bonus(&state, PlayerId(0), DeckArchetype::Midrange);

        // Add flashback keyword
        state
            .objects
            .get_mut(&plain_id)
            .unwrap()
            .keywords
            .push(Keyword::Flashback(
                engine::types::keywords::FlashbackCost::Mana(ManaCost::generic(3)),
            ));
        let score_flashback = zone_bonus(&state, PlayerId(0), DeckArchetype::Midrange);

        assert!(
            score_flashback > score_plain,
            "Flashback card should score higher: {score_flashback} > {score_plain}"
        );
    }

    fn dandan_state() -> GameState {
        GameState::new(engine::types::format::FormatConfig::dandan(), 2, 42)
    }

    fn add_graveyard_cards(
        state: &mut GameState,
        owner: PlayerId,
        n: u64,
        flashback_on_first: bool,
    ) {
        for i in 0..n {
            let id = create_object(
                state,
                CardId(400 + i),
                owner,
                format!("Pile Card {i}"),
                Zone::Graveyard,
            );
            if flashback_on_first && i == 0 {
                state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .keywords
                    .push(Keyword::Flashback(
                        engine::types::keywords::FlashbackCost::Mana(ManaCost::generic(3)),
                    ));
            }
        }
    }

    #[test]
    fn shared_graveyard_cancels_for_both_seats() {
        for archetype in [DeckArchetype::Aggro, DeckArchetype::Control] {
            let mut state = dandan_state();
            add_graveyard_cards(&mut state, PlayerId(1), 3, true);
            assert_eq!(
                state.graveyard_of(PlayerId(1)).len(),
                3,
                "reach: pile is shared"
            );
            assert!(
                state.players[1].graveyard.is_empty(),
                "reach: held by the canonical seat"
            );
            assert!(has_recursion_keyword(
                &state,
                &state.objects[&state.graveyard_of(PlayerId(0))[0]]
            ));
            assert_eq!(zone_bonus(&state, PlayerId(0), archetype), 0.0);
            assert_eq!(zone_bonus(&state, PlayerId(1), archetype), 0.0);
        }
    }

    #[test]
    fn shared_graveyard_leaves_hand_difference_intact() {
        let mut state = dandan_state();
        add_graveyard_cards(&mut state, PlayerId(0), 3, true);
        let hand = create_object(
            &mut state,
            CardId(500),
            PlayerId(0),
            "Expensive".to_string(),
            Zone::Hand,
        );
        state.objects.get_mut(&hand).unwrap().mana_cost = ManaCost::generic(9);
        let weights = ZoneWeights::for_archetype(DeckArchetype::Midrange);
        let expected = weights.hand_card_base;
        assert!((zone_bonus(&state, PlayerId(0), DeckArchetype::Midrange) - expected).abs() < 1e-9);
        assert!((zone_bonus(&state, PlayerId(1), DeckArchetype::Midrange) + expected).abs() < 1e-9);
    }

    #[test]
    fn per_seat_graveyard_counts_for_its_owner_only() {
        let mut state = make_state();
        add_graveyard_cards(&mut state, PlayerId(0), 3, true);
        let weights = ZoneWeights::for_archetype(DeckArchetype::Midrange);
        let expected = 3.0 * weights.graveyard_base + weights.recursion_bonus;
        assert_eq!(state.graveyard_of(PlayerId(0)).len(), 3);
        assert!(state.graveyard_of(PlayerId(1)).is_empty());
        assert!((zone_bonus(&state, PlayerId(0), DeckArchetype::Midrange) - expected).abs() < 1e-9);
        assert!((zone_bonus(&state, PlayerId(1), DeckArchetype::Midrange) + expected).abs() < 1e-9);
    }

    #[test]
    fn available_mana_counts_creature_mana_dorks() {
        use engine::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, Effect, ManaContribution, ManaProduction,
        };
        use engine::types::mana::ManaColor;

        let mut state = make_state();
        state.turn_number = 2; // advance past turn 0 so creatures can lose sickness

        // Add 1 untapped land
        let land_id = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Forest".to_string(),
            Zone::Battlefield,
        );
        let land_obj = state.objects.get_mut(&land_id).unwrap();
        land_obj.card_types.core_types.push(CoreType::Land);

        // Add 1 untapped creature with a mana ability (Llanowar Elves)
        let dork_id = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        let dork_obj = state.objects.get_mut(&dork_id).unwrap();
        dork_obj.card_types.core_types.push(CoreType::Creature);
        dork_obj.set_power(Some(1));
        dork_obj.set_toughness(Some(1));
        // Played on a previous turn — no summoning sickness.
        dork_obj.entered_battlefield_turn = Some(0);
        let mut mana_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Fixed {
                    colors: vec![ManaColor::Green],
                    contribution: ManaContribution::Base,
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: None,
            },
        );
        mana_ability.cost = Some(AbilityCost::Tap);
        Arc::make_mut(&mut dork_obj.abilities).push(mana_ability);

        // Should count both: 1 land + 1 mana dork = 2
        let mana = available_mana(&state, PlayerId(0));
        assert_eq!(mana, 2, "Should count both land and creature mana dork");
    }

    #[test]
    fn control_weights_value_hand_more() {
        let mut state = make_state();
        let id = create_object(
            &mut state,
            CardId(400),
            PlayerId(0),
            "Card".to_string(),
            Zone::Hand,
        );
        state.objects.get_mut(&id).unwrap().mana_cost = ManaCost::generic(5);

        let control_score = zone_bonus(&state, PlayerId(0), DeckArchetype::Control);
        let aggro_score = zone_bonus(&state, PlayerId(0), DeckArchetype::Aggro);

        assert!(
            control_score > aggro_score,
            "Control should value hand cards more: {control_score} > {aggro_score}"
        );
    }

    /// Row 7's discriminator, and the executable form of the availability /
    /// development split: an untapped **Treasure** raises `available_mana` by 1
    /// (it genuinely is one mana right now) while contributing **0** to
    /// development (cracking it must not read as losing a mana source).
    ///
    /// A shared predicate — the round-2 design — makes these two numbers move
    /// together and is what this test exists to forbid.
    #[test]
    fn treasure_is_available_mana_but_not_a_development_source() {
        use engine::game::effects::token::predefined_token_abilities;

        let mut state = make_state();
        let id = create_object(
            &mut state,
            CardId(700),
            PlayerId(0),
            "Treasure".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        Arc::make_mut(&mut obj.abilities).extend(predefined_token_abilities("Treasure"));

        assert_eq!(
            available_mana(&state, PlayerId(0)),
            1,
            "an untapped Treasure IS one mana available right now"
        );
        assert!(
            !is_intrinsic_mana_source(&state.objects[&id]),
            "…but it is a one-shot conversion, not standing manabase development"
        );
    }

    /// A1 — CR 701.10f: Doubling Cube ("{3}, {T}: Double the amount of each type
    /// of unspent mana you have.") is a mana ability, but its yield is the pool
    /// already present: an untapped Cube adds no available mana and is not a
    /// development source. Its parsed shape is built directly.
    #[test]
    fn doubling_cube_is_neither_available_mana_nor_a_development_source() {
        let cube_ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Double {
                target_kind: DoubleTarget::ManaPool { color: None },
                target: TargetFilter::Controller,
            },
        )
        .cost(AbilityCost::Composite {
            costs: vec![
                AbilityCost::Mana {
                    cost: ManaCost::generic(3),
                },
                AbilityCost::Tap,
            ],
        });
        assert!(
            mana_abilities::is_mana_ability(&cube_ability),
            "reach: Doubling Cube's ability is a mana ability"
        );

        let mut state = make_state();
        let id = create_object(
            &mut state,
            CardId(701),
            PlayerId(0),
            "Doubling Cube".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        Arc::make_mut(&mut obj.abilities).push(cube_ability);

        assert_eq!(available_mana(&state, PlayerId(0)), 0);
        assert!(!is_intrinsic_mana_source(&state.objects[&id]));

        state.objects.get_mut(&id).unwrap().tapped = true;
        assert_eq!(available_mana(&state, PlayerId(0)), 0, "tapped: still none");
    }

    /// Row 5's negatives, free from CR 605.1a via `is_mana_ability`'s own guards:
    /// a targeted mana ability and a loyalty-cost mana ability are not mana
    /// abilities at all, so neither is a development source.
    #[test]
    fn targeted_and_loyalty_mana_abilities_are_not_development_sources() {
        use engine::types::ability::{
            AbilityCost, AbilityDefinition, AbilityKind, Effect, ManaProduction, ManaTargetRole,
            QuantityExpr, TargetFilter,
        };

        let mana_effect = || Effect::Mana {
            produced: ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 1 },
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        };

        let mut state = make_state();

        // Loyalty-cost mana ability (Chandra-shaped): CR 605.1a excludes it.
        let loyalty_id = create_object(
            &mut state,
            CardId(800),
            PlayerId(0),
            "Planeswalker".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&loyalty_id).unwrap();
        obj.card_types.core_types.push(CoreType::Planeswalker);
        let mut loyalty = AbilityDefinition::new(AbilityKind::Activated, mana_effect());
        loyalty.cost = Some(AbilityCost::Loyalty { amount: 1 });
        Arc::make_mut(&mut obj.abilities).push(loyalty);
        assert!(!is_intrinsic_mana_source(&state.objects[&loyalty_id]));

        // Targeted mana ability (Jeska's-Will-shaped): CR 605.1a excludes it.
        let targeted_id = create_object(
            &mut state,
            CardId(801),
            PlayerId(0),
            "Artifact".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&targeted_id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        let mut targeted = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Mana {
                produced: ManaProduction::Colorless {
                    count: QuantityExpr::Fixed { value: 1 },
                },
                restrictions: vec![],
                grants: vec![],
                expiry: None,
                target: Some(ManaTargetRole::Recipient {
                    recipient: TargetFilter::Player,
                }),
            },
        );
        targeted.cost = Some(AbilityCost::Tap);
        Arc::make_mut(&mut obj.abilities).push(targeted);
        assert!(!is_intrinsic_mana_source(&state.objects[&targeted_id]));

        // Positive control: the same shape WITHOUT the target is a source, so the
        // two negatives above are not passing because the fixture is inert.
        let ok_id = create_object(
            &mut state,
            CardId(802),
            PlayerId(0),
            "Signet".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&ok_id).unwrap();
        obj.card_types.core_types.push(CoreType::Artifact);
        let mut plain = AbilityDefinition::new(AbilityKind::Activated, mana_effect());
        plain.cost = Some(AbilityCost::Tap);
        Arc::make_mut(&mut obj.abilities).push(plain);
        assert!(is_intrinsic_mana_source(&state.objects[&ok_id]));
    }

    /// `zone_bonus` for P0 with `name` alone in P0's graveyard and nothing else in play.
    fn lone_graveyard_bonus(name: &str) -> f64 {
        graveyard_bonus_beside(name, &[])
    }

    /// `zone_bonus` for P0 with `name` alone in P0's graveyard and P0 controlling `permanents`.
    fn graveyard_bonus_beside(name: &str, permanents: &[&str]) -> f64 {
        use engine::game::scenario::{GameScenario, P0};
        use engine::game::scenario_db::GameScenarioDbExt;
        let db = crate::test_support::shared_integration_card_db();
        let mut scenario = GameScenario::new();
        scenario.add_real_card(P0, name, Zone::Graveyard, db);
        for permanent in permanents {
            scenario.add_real_card(P0, permanent, Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        engine::game::layers::evaluate_layers(runner.state_mut());
        zone_bonus(runner.state(), P0, DeckArchetype::Midrange)
    }

    #[test]
    fn beam_me_up_card_in_graveyard_earns_recursion_bonus() {
        let recursion_bonus = ZoneWeights::for_archetype(DeckArchetype::Midrange).recursion_bonus;
        let flashback = lone_graveyard_bonus("Think Twice");
        let plain = lone_graveyard_bonus("Divination");
        assert!((flashback - plain - recursion_bonus).abs() < 1e-9);
        for name in PRINTED_BEAM_ME_UP_CARDS {
            let bonus = lone_graveyard_bonus(name);
            assert!(
                (bonus - flashback).abs() < 1e-9,
                "{name}: {bonus} vs {flashback}"
            );
        }
    }

    #[test]
    fn graveyard_cast_keywords_earn_recursion_bonus_except_mayhem() {
        let flashback = lone_graveyard_bonus("Think Twice");
        let plain = lone_graveyard_bonus("Divination");
        assert!(flashback > plain);
        for name in [
            "Cling to Dust",
            "Dregscape Zombie",
            "Channeled Dragonfire",
            "Flame Jab",
            "Quasiduplicate",
            "Lunarch Veteran",
            "Sacred Cat",
            "Fanatic of Rhonas",
            "Kitesail Skirmisher",
            "Commit // Memory",
            "Commit",
            "Memory",
        ] {
            let bonus = lone_graveyard_bonus(name);
            assert!(
                (bonus - flashback).abs() < 1e-9,
                "{name}: {bonus} vs {flashback}"
            );
        }
        assert!((lone_graveyard_bonus("Fire // Ice") - plain).abs() < 1e-9);
        // Mayhem needs a discard this turn, which a graveyard card does not show.
        let mayhem = lone_graveyard_bonus("Sadistic Slash");
        assert!((mayhem - plain).abs() < 1e-9, "{mayhem} vs {plain}");
    }

    // CR 113.10 + CR 709.4c: Yixlid Jailer strips both halves of a split card in a graveyard.
    #[test]
    fn yixlid_jailer_removes_recursion_bonus_from_either_split_half() {
        let jailer = &["Yixlid Jailer"];
        let plain = graveyard_bonus_beside("Divination", jailer);
        let recursive: Vec<_> = ["Think Twice", "Commit // Memory", "Commit", "Memory"]
            .into_iter()
            .inspect(|name| assert!(lone_graveyard_bonus(name) > plain, "{name}"))
            .filter(|name| graveyard_bonus_beside(name, jailer) > plain)
            .collect();
        assert!(recursive.is_empty(), "{recursive:?}");
    }
}
