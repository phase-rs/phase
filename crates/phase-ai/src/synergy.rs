use std::collections::HashMap;

use engine::game::DeckEntry;
use engine::types::ability::{AbilityCost, Effect};
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::game_state::GameState;
use engine::types::keywords::Keyword;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::features::spellslinger_prowess::{
    play_origin_admits, trigger_only_sacrifices_its_source, valid_card_admits_instant_or_sorcery,
    PayoffCast,
};

/// Pre-computed synergy scores for each card in a deck.
///
/// Built once per game from `DeckEntry` data. Each card gets a score
/// representing how well it synergizes with the rest of the deck.
#[derive(Debug, Clone)]
pub struct SynergyGraph {
    scores: HashMap<String, f64>,
}

impl SynergyGraph {
    /// Analyze a deck's synergy relationships across all axes.
    pub fn build(deck: &[DeckEntry]) -> Self {
        if deck.is_empty() {
            return Self::empty();
        }

        let mut scores: HashMap<String, f64> = HashMap::new();

        // Detect each axis independently, accumulate into per-card scores
        detect_tribal(deck, &mut scores);
        detect_sacrifice(deck, &mut scores);
        detect_graveyard(deck, &mut scores);
        detect_spellcast(deck, &mut scores);

        Self { scores }
    }

    /// Empty synergy graph — all scores are zero.
    pub fn empty() -> Self {
        Self {
            scores: HashMap::new(),
        }
    }

    /// Look up the pre-computed synergy score for a card by name.
    /// Returns 0.0 if the card has no detected synergy.
    pub fn card_score(&self, name: &str) -> f64 {
        self.scores.get(name).copied().unwrap_or(0.0)
    }

    /// Sum synergy scores for cards currently on the player's battlefield,
    /// weighted by how many synergy partners are co-present.
    pub fn board_synergy_bonus(&self, state: &GameState, player: PlayerId) -> f64 {
        let battlefield_names: Vec<&str> = state
            .battlefield
            .iter()
            .filter_map(|&id| state.objects.get(&id))
            .filter(|obj| obj.controller == player && obj.zone == Zone::Battlefield)
            .map(|obj| obj.name.as_str())
            .collect();

        if battlefield_names.is_empty() {
            return 0.0;
        }

        // Each card's synergy score contributes proportionally to how many
        // partners are present (diminishing returns via sqrt scaling).
        let partner_factor = (battlefield_names.len() as f64).sqrt();
        battlefield_names
            .iter()
            .map(|&name| self.scores.get(name).copied().unwrap_or(0.0))
            .sum::<f64>()
            * partner_factor
            / battlefield_names.len() as f64
    }
}

impl Default for SynergyGraph {
    fn default() -> Self {
        Self::empty()
    }
}

// ─── Axis detection ──────────────────────────────────────────────────

/// Tribal: count creature subtypes. Types with ≥3 cards get synergy points.
fn detect_tribal(deck: &[DeckEntry], scores: &mut HashMap<String, f64>) {
    let mut type_counts: HashMap<&str, u32> = HashMap::new();
    let mut card_types: HashMap<&str, Vec<&str>> = HashMap::new();

    for entry in deck {
        if !entry
            .card
            .card_type
            .core_types
            .contains(&CoreType::Creature)
        {
            continue;
        }
        // Changeling counts for all types — we'll handle it below
        let is_changeling = entry.card.keywords.contains(&Keyword::Changeling);
        for subtype in &entry.card.card_type.subtypes {
            *type_counts.entry(subtype.as_str()).or_insert(0) += entry.count;
            card_types
                .entry(entry.card.name.as_str())
                .or_default()
                .push(subtype.as_str());
        }
        if is_changeling {
            card_types
                .entry(entry.card.name.as_str())
                .or_default()
                .push("__changeling__");
        }
    }

    // Find types with ≥3 cards (tribal threshold)
    let tribal_types: Vec<&str> = type_counts
        .iter()
        .filter(|(_, &count)| count >= 3)
        .map(|(&t, _)| t)
        .collect();

    if tribal_types.is_empty() {
        return;
    }

    for entry in deck {
        let name = entry.card.name.as_str();
        let card_subtypes = card_types.get(name);
        let has_tribal = card_subtypes.is_some_and(|types| {
            types.contains(&"__changeling__") || types.iter().any(|t| tribal_types.contains(t))
        });
        if has_tribal {
            *scores.entry(name.to_string()).or_insert(0.0) += 0.3;
        }
    }
}

/// Sacrifice: cards with sacrifice costs synergize with token producers.
fn detect_sacrifice(deck: &[DeckEntry], scores: &mut HashMap<String, f64>) {
    let mut sac_outlets = Vec::new();
    let mut token_producers = Vec::new();

    for entry in deck {
        if has_sacrifice_cost(&entry.card) {
            sac_outlets.push(entry.card.name.as_str());
        }
        if produces_tokens(&entry.card) {
            token_producers.push(entry.card.name.as_str());
        }
    }

    if sac_outlets.is_empty() || token_producers.is_empty() {
        return;
    }

    let bonus = 0.25;
    for name in sac_outlets {
        *scores.entry(name.to_string()).or_insert(0.0) += bonus;
    }
    for name in token_producers {
        *scores.entry(name.to_string()).or_insert(0.0) += bonus;
    }
}

/// Graveyard: mill/discard/surveil synergize with recursion keywords.
fn detect_graveyard(deck: &[DeckEntry], scores: &mut HashMap<String, f64>) {
    let mut fillers = Vec::new();
    let mut recursion = Vec::new();

    for entry in deck {
        if fills_graveyard(&entry.card) {
            fillers.push(entry.card.name.as_str());
        }
        if has_recursion(&entry.card) {
            recursion.push(entry.card.name.as_str());
        }
    }

    if fillers.is_empty() || recursion.is_empty() {
        return;
    }

    let bonus = 0.3;
    for name in fillers {
        *scores.entry(name.to_string()).or_insert(0.0) += bonus;
    }
    for name in recursion {
        *scores.entry(name.to_string()).or_insert(0.0) += bonus;
    }
}

/// Spellcast: instant/sorcery density synergizes with spellcast triggers.
fn detect_spellcast(deck: &[DeckEntry], scores: &mut HashMap<String, f64>) {
    let mut spell_count = 0u32;
    let mut trigger_cards = Vec::new();

    for entry in deck {
        if entry.card.card_type.core_types.contains(&CoreType::Instant)
            || entry.card.card_type.core_types.contains(&CoreType::Sorcery)
        {
            spell_count += entry.count;
        }
        if has_spellcast_trigger(&entry.card) {
            trigger_cards.push(entry.card.name.as_str());
        }
    }

    // Need meaningful spell density (≥8) and at least one trigger to matter
    if spell_count < 8 || trigger_cards.is_empty() {
        return;
    }

    let density_bonus = (spell_count as f64 / 20.0).min(1.0) * 0.4;
    for name in trigger_cards {
        *scores.entry(name.to_string()).or_insert(0.0) += density_bonus;
    }
}

// ─── Card property detectors ─────────────────────────────────────────

fn has_sacrifice_cost(card: &CardFace) -> bool {
    card.abilities.iter().any(|ability| {
        ability
            .cost
            .as_ref()
            .is_some_and(|c| matches!(c, AbilityCost::Sacrifice(_)))
    })
}

fn produces_tokens(card: &CardFace) -> bool {
    card.abilities
        .iter()
        .any(|ability| matches!(&*ability.effect, Effect::Token { .. }))
}

fn fills_graveyard(card: &CardFace) -> bool {
    card.abilities.iter().any(|ability| {
        matches!(
            &*ability.effect,
            Effect::Mill { .. } | Effect::DiscardCard { .. } | Effect::Surveil { .. }
        )
    })
}

fn has_recursion(card: &CardFace) -> bool {
    card.keywords.iter().any(|kw| {
        matches!(
            kw,
            Keyword::Flashback(..) | Keyword::Escape(_) | Keyword::Unearth(..)
        )
    })
}

fn has_spellcast_trigger(card: &CardFace) -> bool {
    card.triggers.iter().any(|trigger| {
        // CR 601.1a: "playing a card" includes casting it as a spell, so a
        // `PlayCard` trigger ("play a land or cast a spell") fires on casts too.
        // CR 607.2a: a `PlayCard` trigger scoped to cards "exiled with [this
        // object]" fires only for its linked exile, not for an arbitrary spell.
        // CR 601.2a: one that watches a named origin (Klaw's 'from exile',
        // Shadow of the Goblin's 'from anywhere other than your hand') pays off
        // only casts from that origin, which deck density does not supply.
        // CR 701.21a: a trigger that only sacrifices its own source (Juju
        // Bubble) is a drawback, not a spellcast payoff.
        // CR 205.2a: a `PlayCard` trigger that watches a card filter (Rendmaw,
        // Creaking Nest's "a card with two or more card types") pays off only
        // the spells that filter admits, so it needs one an instant or sorcery
        // can meet.
        let mode_ok = match trigger.mode {
            TriggerMode::SpellCast | TriggerMode::SpellCastOrCopy => true,
            TriggerMode::PlayCard => valid_card_admits_instant_or_sorcery(trigger),
            _ => false,
        };
        mode_ok
            && play_origin_admits(trigger, PayoffCast::AnyCast)
            && !trigger_only_sacrifices_its_source(trigger)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::spellslinger_prowess::is_cast_payoff_parts;
    use engine::game::zones::create_object;
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{
        AbilityCondition, AbilityCost, AbilityDefinition, AbilityKind, Comparator, FilterProp,
        OriginConstraint, PtValue, QuantityExpr, SacrificeCost, SacrificeSelection, TargetFilter,
        TriggerDefinition, TypeFilter, TypedFilter,
    };
    use engine::types::card_type::CardType;
    use engine::types::identifiers::CardId;
    use engine::types::mana::ManaCost;

    fn creature_entry(name: &str, subtypes: Vec<&str>) -> DeckEntry {
        DeckEntry {
            card: CardFace {
                name: name.to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Creature],
                    subtypes: subtypes.into_iter().map(String::from).collect(),
                    ..Default::default()
                },
                ..Default::default()
            },
            count: 4,
        }
    }

    fn sac_outlet_entry(name: &str) -> DeckEntry {
        let mut ability = AbilityDefinition::new(
            AbilityKind::Activated,
            Effect::Scry {
                count: QuantityExpr::Fixed { value: 1 },
                target: engine::types::ability::TargetFilter::Controller,
            },
        );
        ability.cost = Some(AbilityCost::Sacrifice(SacrificeCost::count(
            TargetFilter::Any,
            1,
        )));
        DeckEntry {
            card: CardFace {
                name: name.to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Creature],
                    ..Default::default()
                },
                abilities: vec![ability],
                ..Default::default()
            },
            count: 4,
        }
    }

    fn token_producer_entry(name: &str) -> DeckEntry {
        DeckEntry {
            card: CardFace {
                name: name.to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Sorcery],
                    ..Default::default()
                },
                abilities: vec![AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::Token {
                        attack_requirement: None,
                        enters_blocking: None,
                        name: "Goblin".to_string(),
                        count: QuantityExpr::Fixed { value: 2 },
                        power: PtValue::Fixed(1),
                        toughness: PtValue::Fixed(1),
                        colors: Vec::new(),
                        types: Vec::new(),
                        keywords: Vec::new(),
                        tapped: false,
                        owner: TargetFilter::Controller,
                        attach_to: None,
                        enters_attacking: false,
                        attack_destination:
                            engine::types::ability::TokenAttackDestination::ControllerChooses,
                        supertypes: vec![],
                        static_abilities: vec![],
                        enter_with_counters: vec![],
                        additional_members: Vec::new(),
                    },
                )],
                ..Default::default()
            },
            count: 4,
        }
    }

    fn spell_entry(name: &str) -> DeckEntry {
        DeckEntry {
            card: CardFace {
                name: name.to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Instant],
                    ..Default::default()
                },
                mana_cost: ManaCost::generic(1),
                ..Default::default()
            },
            count: 4,
        }
    }

    fn spellcast_trigger_entry(name: &str) -> DeckEntry {
        DeckEntry {
            card: CardFace {
                name: name.to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Creature],
                    ..Default::default()
                },
                triggers: vec![TriggerDefinition::new(TriggerMode::SpellCast)],
                ..Default::default()
            },
            count: 2,
        }
    }

    #[test]
    fn tribal_synergy_detected() {
        // 8+ Elves should produce tribal synergy
        let deck = vec![
            creature_entry("Llanowar Elves", vec!["Elf"]),
            creature_entry("Elvish Mystic", vec!["Elf"]),
            creature_entry("Elvish Archdruid", vec!["Elf"]),
        ];
        let graph = SynergyGraph::build(&deck);
        assert!(
            graph.scores.values().any(|&s| s > 0.0),
            "Tribal deck should have synergy scores"
        );
    }

    #[test]
    fn sacrifice_synergy_detected() {
        let deck = vec![
            sac_outlet_entry("Viscera Seer"),
            token_producer_entry("Dragon Fodder"),
        ];
        let graph = SynergyGraph::build(&deck);
        let seer_score = graph.scores.get("Viscera Seer").copied().unwrap_or(0.0);
        let fodder_score = graph.scores.get("Dragon Fodder").copied().unwrap_or(0.0);
        assert!(
            seer_score > 0.0 && fodder_score > 0.0,
            "Sac outlet + token producer should have positive synergy: seer={seer_score}, fodder={fodder_score}"
        );
    }

    #[test]
    fn spellcast_synergy_detected() {
        // 10+ instants/sorceries + spellcast trigger creature
        let deck = vec![
            spell_entry("Lightning Bolt"),
            spell_entry("Opt"),
            spell_entry("Counterspell"),
            spellcast_trigger_entry("Young Pyromancer"),
        ];
        let graph = SynergyGraph::build(&deck);
        let pyro_score = graph.scores.get("Young Pyromancer").copied().unwrap_or(0.0);
        assert!(
            pyro_score > 0.0,
            "Spellcast trigger in spell-heavy deck should have synergy: {pyro_score}"
        );
    }

    #[test]
    fn no_synergy_in_random_deck() {
        // Each creature type has only 1 copy (count=1) — below tribal threshold.
        let deck = vec![
            DeckEntry {
                card: CardFace {
                    name: "Grizzly Bears".to_string(),
                    card_type: CardType {
                        core_types: vec![CoreType::Creature],
                        subtypes: vec!["Bear".to_string()],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                count: 1,
            },
            DeckEntry {
                card: CardFace {
                    name: "Hill Giant".to_string(),
                    card_type: CardType {
                        core_types: vec![CoreType::Creature],
                        subtypes: vec!["Giant".to_string()],
                        ..Default::default()
                    },
                    ..Default::default()
                },
                count: 1,
            },
            DeckEntry {
                card: CardFace {
                    name: "Shock".to_string(),
                    card_type: CardType {
                        core_types: vec![CoreType::Instant],
                        ..Default::default()
                    },
                    mana_cost: ManaCost::generic(1),
                    ..Default::default()
                },
                count: 2,
            },
        ];
        let graph = SynergyGraph::build(&deck);
        let total: f64 = graph.scores.values().sum();
        assert!(
            total < 0.01,
            "Random deck should have near-zero synergy: {total}"
        );
    }

    #[test]
    fn board_bonus_scales_with_partners() {
        let deck = vec![
            creature_entry("Llanowar Elves", vec!["Elf"]),
            creature_entry("Elvish Mystic", vec!["Elf"]),
            creature_entry("Elvish Archdruid", vec!["Elf"]),
        ];
        let graph = SynergyGraph::build(&deck);

        // State with 1 elf on battlefield
        let mut state = GameState::new_two_player(42);
        let id1 = create_object(
            &mut state,
            CardId(100),
            PlayerId(0),
            "Llanowar Elves".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id1).unwrap().controller = PlayerId(0);
        let bonus_1 = graph.board_synergy_bonus(&state, PlayerId(0));

        // Add a second elf
        let id2 = create_object(
            &mut state,
            CardId(101),
            PlayerId(0),
            "Elvish Mystic".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id2).unwrap().controller = PlayerId(0);
        let bonus_2 = graph.board_synergy_bonus(&state, PlayerId(0));

        assert!(
            bonus_2 > bonus_1,
            "More synergy partners should increase bonus: {bonus_2} > {bonus_1}"
        );
    }

    /// CR 601.1a: "playing a card" includes casting it as a spell, so Recycle's
    /// parsed `PlayCard` trigger ("Whenever you play a card") is a spellcast
    /// trigger, like Inexorable Tide's parsed `SpellCast` trigger and The
    /// Endstone's `SpellCast` half of "play a land or cast a spell" (CR 603.2).
    /// Voltaic Visionary's linked-exile `PlayCard` trigger is not (CR 607.2a).
    #[test]
    fn parsed_play_card_trigger_is_spellcast_trigger() {
        let face = |oracle: &str, name: &str, card_type: &str| {
            let parsed = parse_oracle_text(oracle, name, &[], &[card_type.to_string()], &[]);
            CardFace {
                name: name.to_string(),
                triggers: parsed.triggers,
                ..Default::default()
            }
        };

        let tide = face(
            "Whenever you cast a spell, proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)",
            "Inexorable Tide",
            "Enchantment",
        );
        assert!(tide
            .triggers
            .iter()
            .any(|t| t.mode == TriggerMode::SpellCast));
        assert!(has_spellcast_trigger(&tide));

        let recycle = face(
            "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.",
            "Recycle",
            "Enchantment",
        );
        assert!(
            recycle
                .triggers
                .iter()
                .any(|t| t.mode == TriggerMode::PlayCard),
            "got {:?}",
            recycle.triggers
        );
        assert!(
            !recycle.triggers.iter().any(|t| matches!(
                t.mode,
                TriggerMode::SpellCast | TriggerMode::SpellCastOrCopy
            )),
            "the cast half must come only from PlayCard: {:?}",
            recycle.triggers
        );
        assert!(has_spellcast_trigger(&recycle));

        let endstone = face(
            "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.",
            "The Endstone",
            "Artifact",
        );
        assert!(
            endstone
                .triggers
                .iter()
                .any(|t| t.mode == TriggerMode::SpellCast),
            "got {:?}",
            endstone.triggers
        );
        assert!(has_spellcast_trigger(&endstone));

        // CR 607.2a: Voltaic Visionary's `PlayCard` trigger is scoped to cards
        // exiled with it, so it is not a spellcast trigger.
        let visionary = face(
            "{T}: This creature deals 2 damage to you. Exile the top card of your library. You may play that card this turn. Activate only as a sorcery.\nWhen you play a card exiled with this creature, transform this creature.",
            "Voltaic Visionary",
            "Creature",
        );
        assert!(
            visionary
                .triggers
                .iter()
                .any(|t| t.mode == TriggerMode::PlayCard
                    && t.play_origin_qualifier
                        == Some(engine::types::ability::PlayOriginQualifier::ExiledWithSource)),
            "got {:?}",
            visionary.triggers
        );
        assert!(!has_spellcast_trigger(&visionary));
    }

    /// CR 701.21a: a trigger whose only instruction sacrifices its own source
    /// (Juju Bubble, Illusory Demon, Skittering Skirge) is a drawback the cast
    /// sets off, not spellcast synergy. The Endstone's cast half and Dreamcatcher's
    /// "you may sacrifice this creature. If you do, draw a card." pay off the
    /// cast and keep their density bonus.
    #[test]
    fn self_sacrifice_cast_trigger_is_not_spellcast_synergy() {
        let face = |oracle: &str, name: &str, card_type: &str| {
            let parsed = parse_oracle_text(oracle, name, &[], &[card_type.to_string()], &[]);
            DeckEntry {
                card: CardFace {
                    name: name.to_string(),
                    triggers: parsed.triggers,
                    ..Default::default()
                },
                count: 1,
            }
        };
        let juju = face(
            "Cumulative upkeep {1} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nWhen you play a card, sacrifice this artifact.\n{2}: You gain 1 life.",
            "Juju Bubble",
            "Artifact",
        );
        let demon = face(
            "Flying\nWhen you cast a spell, sacrifice this creature.",
            "Illusory Demon",
            "Creature",
        );
        let skirge = face(
            "Flying\nWhen you cast a creature spell, sacrifice this creature.",
            "Skittering Skirge",
            "Creature",
        );
        let endstone = face(
            "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.",
            "The Endstone",
            "Artifact",
        );
        let dreamcatcher = face(
            "Whenever you cast a Spirit or Arcane spell, you may sacrifice this creature. If you do, draw a card.",
            "Dreamcatcher",
            "Creature",
        );

        // Reach guards: each negative has the one trigger shape every earlier
        // check accepts, whose instruction sacrifices its own source.
        fn self_sacrifice(entry: &DeckEntry, mode: TriggerMode) -> &TriggerDefinition {
            let matching: Vec<_> = entry
                .card
                .triggers
                .iter()
                .filter(|t| t.mode == mode)
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "{}: got {:?}",
                entry.card.name,
                entry.card.triggers
            );
            let t = matching[0];
            assert_eq!(t.play_origin_qualifier, None, "{}", entry.card.name);
            assert!(
                matches!(
                    t.execute.as_deref().map(|e| &*e.effect),
                    Some(Effect::Sacrifice {
                        target: TargetFilter::SelfRef,
                        ..
                    })
                ),
                "{}: got {:?}",
                entry.card.name,
                t.execute
            );
            t
        }
        for (entry, mode) in [
            (&juju, TriggerMode::PlayCard),
            (&demon, TriggerMode::SpellCast),
        ] {
            let t = self_sacrifice(entry, mode);
            assert_eq!(t.valid_target, Some(TargetFilter::Controller));
            assert_eq!(t.valid_card, None);
        }
        let skirge_trigger = self_sacrifice(&skirge, TriggerMode::SpellCast);
        assert!(
            matches!(
                &skirge_trigger.valid_card,
                Some(TargetFilter::Typed(typed)) if typed.type_filters == vec![TypeFilter::Creature]
            ),
            "got {:?}",
            skirge_trigger.valid_card
        );
        // Dreamcatcher's control: an optional caster-scoped cast trigger over
        // Spirit or Arcane, an optional sacrifice of itself (CR 701.21a), and a
        // draw conditioned on that sacrifice (CR 608.2c: "if you do").
        {
            let cast: Vec<_> = dreamcatcher
                .card
                .triggers
                .iter()
                .filter(|t| t.mode == TriggerMode::SpellCast)
                .collect();
            assert_eq!(cast.len(), 1, "got {:?}", dreamcatcher.card.triggers);
            let t = cast[0];
            assert_eq!(t.valid_target, Some(TargetFilter::Controller));
            let subtype = |name: &str| {
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Subtype(name.to_string())],
                    ..TypedFilter::default()
                })
            };
            assert_eq!(
                t.valid_card,
                Some(TargetFilter::Or {
                    filters: vec![subtype("Spirit"), subtype("Arcane")],
                }),
            );
            assert!(t.optional, "the trigger-level 'you may'");
            let execute = t
                .execute
                .as_deref()
                .expect("Dreamcatcher's trigger has an effect");
            assert!(execute.optional, "the sacrifice is optional");
            assert!(
                matches!(
                    &*execute.effect,
                    Effect::Sacrifice {
                        target: TargetFilter::SelfRef,
                        count: SacrificeSelection::Count(QuantityExpr::Fixed { value: 1 }),
                        ..
                    }
                ),
                "got {:?}",
                execute.effect
            );
            let draw = execute
                .sub_ability
                .as_deref()
                .expect("the 'if you do' draw");
            assert!(
                matches!(
                    &*draw.effect,
                    Effect::Draw {
                        count: QuantityExpr::Fixed { value: 1 },
                        target: TargetFilter::Controller,
                    }
                ),
                "got {:?}",
                draw.effect
            );
            assert_eq!(draw.condition, Some(AbilityCondition::effect_performed()));
        }

        let deck = vec![
            spell_entry("Lightning Bolt"),
            spell_entry("Opt"),
            spell_entry("Counterspell"),
            juju,
            demon,
            skirge,
            endstone,
            dreamcatcher,
        ];
        let graph = SynergyGraph::build(&deck);
        assert!(graph.card_score("The Endstone") > 0.0);
        assert!(graph.card_score("Dreamcatcher") > 0.0);
        assert_eq!(graph.card_score("Juju Bubble"), 0.0);
        assert_eq!(graph.card_score("Illusory Demon"), 0.0);
        assert_eq!(graph.card_score("Skittering Skirge"), 0.0);
    }

    /// CR 601.2a: Klaw, Master of Sound's "Whenever you play a card from exile"
    /// and Shadow of the Goblin's "Whenever you play a land or cast a spell from
    /// anywhere other than your hand" pay off only casts from a named origin,
    /// which deck spell density does not supply. Recycle's unqualified
    /// "Whenever you play a card" keeps its bonus (CR 601.1a), as does The
    /// Endstone's `SpellCast` half of "Whenever you play a land or cast a spell".
    #[test]
    fn origin_constrained_play_trigger_is_not_spellcast_synergy() {
        let face = |oracle: &str, name: &str, card_type: &str| {
            let parsed = parse_oracle_text(oracle, name, &[], &[card_type.to_string()], &[]);
            DeckEntry {
                card: CardFace {
                    name: name.to_string(),
                    triggers: parsed.triggers,
                    ..Default::default()
                },
                count: 1,
            }
        };
        let klaw = face(
            "Deathtouch\nWhenever you play a card from exile, Klaw gains indestructible until end of turn.\nWhenever Klaw deals combat damage to a player, look at the top card of that player's library, then exile it face down. You may play it for as long as it remains exiled. Mana of any type can be spent to cast a spell this way.",
            "Klaw, Master of Sound",
            "Creature",
        );
        let shadow = face(
            "Unreliable Visions — At the beginning of your first main phase, discard a card. If you do, draw a card.\nUndying Vengeance — Whenever you play a land or cast a spell from anywhere other than your hand, this enchantment deals 1 damage to each opponent.",
            "Shadow of the Goblin",
            "Enchantment",
        );
        let recycle = face(
            "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.",
            "Recycle",
            "Enchantment",
        );
        let endstone = face(
            "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.",
            "The Endstone",
            "Artifact",
        );
        // Reach guards: one caster-scoped, any-card `PlayCard` trigger with no
        // linked-exile qualifier each, so only the cast origin differs.
        for (entry, origin) in [
            (&klaw, OriginConstraint::Equals(Zone::Exile)),
            (&shadow, OriginConstraint::NotEquals(Zone::Hand)),
            (&recycle, OriginConstraint::Any),
        ] {
            let found: Vec<_> = entry
                .card
                .triggers
                .iter()
                .filter(|t| t.mode == TriggerMode::PlayCard)
                .collect();
            assert_eq!(
                found.len(),
                1,
                "{}: {:?}",
                entry.card.name,
                entry.card.triggers
            );
            let t = found[0];
            assert_eq!(t.spell_cast_origin, origin, "{}", entry.card.name);
            assert_eq!(t.valid_target, Some(TargetFilter::Controller));
            assert_eq!(t.valid_card, None);
            assert_eq!(t.play_origin_qualifier, None);
            assert!(!trigger_only_sacrifices_its_source(t));
        }
        assert!(has_spellcast_trigger(&recycle.card));
        assert!(has_spellcast_trigger(&endstone.card));
        assert!(!has_spellcast_trigger(&klaw.card));
        assert!(!has_spellcast_trigger(&shadow.card));

        let deck = vec![
            spell_entry("Lightning Bolt"),
            spell_entry("Opt"),
            spell_entry("Counterspell"),
            klaw,
            shadow,
            recycle,
            endstone,
        ];
        let graph = SynergyGraph::build(&deck);
        assert!(graph.card_score("Recycle") > 0.0);
        assert!(graph.card_score("The Endstone") > 0.0);
        assert_eq!(graph.card_score("Klaw, Master of Sound"), 0.0);
        assert_eq!(graph.card_score("Shadow of the Goblin"), 0.0);
    }

    /// CR 603.2 + CR 205.2a: Rendmaw, Creaking Nest's "whenever you play a card
    /// with two or more card types" fires only for a played card with two or
    /// more card types. Dark Ritual and Duress each have one card type, and the
    /// density inputs cannot prove a two-type card, so their density gives
    /// Rendmaw no spellcast credit. Recycle's unfiltered "Whenever you play a
    /// card" and The Endstone's "cast a spell" half keep theirs.
    #[test]
    fn filtered_play_trigger_gets_no_density_credit_from_incompatible_spells() {
        let face = |oracle: &str, name: &str, card_type: &str| {
            let parsed = parse_oracle_text(oracle, name, &[], &[card_type.to_string()], &[]);
            DeckEntry {
                card: CardFace {
                    name: name.to_string(),
                    triggers: parsed.triggers,
                    ..Default::default()
                },
                count: 1,
            }
        };
        let rendmaw = face(
            "Reach, menace\nWhen Rendmaw enters and whenever you play a card with two or more card types, each player creates a tapped 2/2 black Bird creature token with flying. The tokens are goaded for the rest of the game. (They attack each combat if able and attack a player other than you if able.)",
            "Rendmaw, Creaking Nest",
            "Creature",
        );
        let recycle = face(
            "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.",
            "Recycle",
            "Enchantment",
        );
        let endstone = face(
            "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.",
            "The Endstone",
            "Artifact",
        );
        // Dark Ritual (Instant): "Add {B}{B}{B}." Duress (Sorcery): "Target
        // opponent reveals their hand. You choose a noncreature, nonland card
        // from it. That player discards that card." One card type each.
        let dark_ritual = spell_entry("Dark Ritual");
        let mut duress = spell_entry("Duress");
        duress.card.card_type.core_types = vec![CoreType::Sorcery];

        // Reach guards.
        let play_cards = |entry: &DeckEntry, mode: TriggerMode| -> Vec<TriggerDefinition> {
            entry
                .card
                .triggers
                .iter()
                .filter(|t| t.mode == mode)
                .cloned()
                .collect()
        };
        let rendmaw_play = play_cards(&rendmaw, TriggerMode::PlayCard);
        assert_eq!(rendmaw_play.len(), 1, "got {:?}", rendmaw.card.triggers);
        assert_eq!(
            rendmaw_play[0].valid_card,
            Some(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Card],
                properties: vec![FilterProp::CardTypeCount {
                    comparator: Comparator::GE,
                    count: 2,
                }],
                ..TypedFilter::default()
            }))
        );
        assert_eq!(rendmaw_play[0].spell_cast_origin, OriginConstraint::Any);
        assert_eq!(rendmaw_play[0].valid_target, Some(TargetFilter::Controller));
        let recycle_play = play_cards(&recycle, TriggerMode::PlayCard);
        assert_eq!(recycle_play.len(), 1, "got {:?}", recycle.card.triggers);
        assert_eq!(recycle_play[0].valid_card, None);
        assert_eq!(
            play_cards(&endstone, TriggerMode::SpellCast).len(),
            1,
            "got {:?}",
            endstone.card.triggers
        );
        assert!(!is_cast_payoff_parts(&rendmaw.card.triggers));

        // Paired positives.
        assert!(has_spellcast_trigger(&recycle.card));
        assert!(has_spellcast_trigger(&endstone.card));
        let deck = vec![dark_ritual, duress, rendmaw.clone(), recycle, endstone];
        let graph = SynergyGraph::build(&deck);
        assert!(graph.card_score("Recycle") > 0.0);
        assert!(graph.card_score("The Endstone") > 0.0);

        // Red at 5bc5277: the PlayCard arm had no `valid_card` check.
        let rendmaw_credit = has_spellcast_trigger(&rendmaw.card);
        let rendmaw_score = graph.card_score("Rendmaw, Creaking Nest");
        assert!(
            !rendmaw_credit && rendmaw_score == 0.0,
            "Rendmaw spellcast trigger: {rendmaw_credit}; score: {rendmaw_score}"
        );
    }
}
