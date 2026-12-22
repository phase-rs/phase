//! Brain Pry — "Choose a nonland card name. Target player reveals their hand.
//! That player discards a card with that name. If they can't, you draw a card."
//!
//! CR 608.2d: the chosen name is public information, so the game log must state
//! it. CR 608.2c: the discard is limited to cards with that name (CR 201.2a), and
//! the "if they can't" rider draws only when no such card was discarded.

use engine::game::engine::select_priority_passing_mode;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCondition, AbilityDefinition, ChoiceType, Effect, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{ActionResult, CastPaymentMode, PriorityPassingMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::log::{GameLogEntry, LogCategory, LogImportance, LogSegment, LogVisibility};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const BRAIN_PRY: &str = "Choose a nonland card name. Target player reveals their hand. That \
player discards a card with that name. If they can't, you draw a card.";

const REGROWTH: &str = "Return target card from your graveyard to your hand.";

struct Setup {
    runner: GameRunner,
    hand: Vec<ObjectId>,
}

fn setup(opponent_hand: &[&str]) -> (Setup, ObjectId) {
    let mut scenario = GameScenario::new_n_player(2, 11);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Library Card"]);
    let hand = opponent_hand
        .iter()
        .map(|name| scenario.add_card_to_hand(P1, name))
        .collect();
    let mut builder = scenario.add_spell_to_hand_from_oracle(P0, "Brain Pry", false, BRAIN_PRY);
    builder.with_mana_cost(ManaCost::Cost {
        generic: 1,
        shards: vec![ManaCostShard::Black],
    });
    let spell = builder.id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, spell, false, vec![]),
            ManaUnit::new(ManaType::Black, spell, false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = ["Opt", "Shock", "Lightning Bolt", "Éowyn, Shieldmaiden"]
        .map(String::from)
        .into();
    (Setup { runner, hand }, spell)
}

/// Resolves Brain Pry targeting P1 and returns the action result of naming a card.
fn cast_naming(setup: &mut Setup, spell: ObjectId, named: &str) -> ActionResult {
    let runner = &mut setup.runner;
    runner.cast(spell).target_player(P1).commit();
    let pass = runner.act(GameAction::PassPriority).expect("caster passes");
    assert_eq!(pass.waiting_for, WaitingFor::Priority { player: P1 });
    let prompt = runner
        .act(GameAction::PassPriority)
        .expect("opponent passes");
    // CR 608.2d: the controller announces the card name during resolution.
    assert!(
        matches!(
            prompt.waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::CardName { .. },
                ..
            }
        ),
        "expected Brain Pry's card-name prompt, got {:?}",
        prompt.waiting_for
    );
    let named = runner
        .act(GameAction::ChooseOption {
            choice: named.to_string(),
        })
        .expect("name a card");
    if let WaitingFor::DiscardChoice { player, cards, .. } = &named.waiting_for {
        assert_eq!(*player, P1);
        runner
            .act(GameAction::SelectCards {
                cards: vec![cards[0]],
            })
            .expect("discard the named card");
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    named
}

fn walk<'a>(def: &'a AbilityDefinition, out: &mut Vec<&'a AbilityDefinition>) {
    out.push(def);
    if let Some(sub) = def.sub_ability.as_deref() {
        walk(sub, out);
    }
}

#[test]
fn parses_discard_filter_and_if_they_cant_rider() {
    let parsed = engine::parser::oracle::parse_oracle_text(
        BRAIN_PRY,
        "Brain Pry",
        &[],
        &["Sorcery".to_owned()],
        &[],
    );
    let mut chain = Vec::new();
    walk(&parsed.abilities[0], &mut chain);
    assert!(matches!(
        &*chain[0].effect,
        Effect::Choose {
            choice_type: ChoiceType::CardName { .. },
            ..
        }
    ));
    let Effect::Discard { filter, .. } = &*chain[2].effect else {
        panic!("expected Discard, got {:?}", chain[2].effect);
    };
    assert_eq!(filter.as_ref(), Some(&TargetFilter::HasChosenName));
    assert!(matches!(&*chain[3].effect, Effect::Draw { .. }));
    assert!(matches!(
        chain[3].condition,
        Some(AbilityCondition::Not { .. })
    ));
}

fn card_naming_row(result: &ActionResult) -> &GameLogEntry {
    let mut rows = result.log_entries.iter().filter(
        |entry| matches!(entry.segments.get(1), Some(LogSegment::Text(text)) if text == " names "),
    );
    let row = rows.next().expect("the naming action publishes a log row");
    assert!(rows.next().is_none(), "only one card name was announced");
    assert_eq!(row.category, LogCategory::Special);
    assert_eq!(row.presentation.visibility, LogVisibility::Public);
    row
}

#[test]
fn naming_a_card_is_logged_and_only_that_card_is_discarded() {
    let (mut setup, spell) = setup(&["Opt", "Shock"]);
    let named = cast_naming(&mut setup, spell, "Shock");
    let state = setup.runner.state();

    assert!(named.events.iter().any(|event| matches!(
        event,
        GameEvent::CardNamed { player_id: P0, source_id: Some(source), name }
            if *source == spell && name == "Shock"
    )));
    let row = card_naming_row(&named);
    assert_eq!(row.presentation.importance, LogImportance::Context);
    assert_eq!(
        row.segments,
        [
            LogSegment::PlayerName {
                name: "Player 1".into(),
                player_id: P0,
            },
            LogSegment::Text(" names ".into()),
            LogSegment::Text("Shock".into()),
            LogSegment::Text(" for ".into()),
            LogSegment::CardName {
                name: "Brain Pry".into(),
                object_id: spell,
            },
        ]
    );
    assert_eq!(state.objects[&setup.hand[1]].zone, Zone::Graveyard);
    assert_eq!(state.objects[&setup.hand[0]].zone, Zone::Hand);
    assert_eq!(
        state.players[0].hand.len(),
        0,
        "a discard happened: no draw"
    );
}

#[test]
fn naming_for_a_permanent_entering_from_hand_omits_the_source_until_entry() {
    let db = crate::support::shared_card_db().expect("committed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let show_and_tell = scenario.add_real_card(P0, "Show and Tell", Zone::Hand, db);
    let needle = scenario.add_real_card(P1, "Pithing Needle", Zone::Hand, db);
    let plains = scenario.add_land_to_hand(P1, "Plains").id();
    scenario.add_land_to_hand(P0, "Island");
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, show_and_tell, false, vec![]); 3],
    );
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = [String::from("Shock")].into();

    runner.cast(show_and_tell).commit();
    runner.act(GameAction::PassPriority).expect("caster passes");
    let first = runner
        .act(GameAction::PassPriority)
        .expect("opponent passes");
    assert!(matches!(
        first.waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    let second = runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("caster declines Show and Tell");
    assert!(matches!(
        second.waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    let offer = runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("opponent accepts Show and Tell");
    assert!(matches!(
        offer.waiting_for,
        WaitingFor::EffectZoneChoice { player: P1, cards, .. }
            if cards.contains(&needle) && cards.contains(&plains)
    ));
    let prompt = runner
        .act(GameAction::SelectCards {
            cards: vec![needle],
        })
        .expect("select Pithing Needle from hand");

    // CR 614.12a + CR 400.2: the name is chosen while the card is still in a hidden zone.
    assert_eq!(runner.state().objects[&needle].zone, Zone::Hand);
    assert!(matches!(
        prompt.waiting_for,
        WaitingFor::NamedChoice {
            player: P1,
            choice_type: ChoiceType::CardName { .. },
            ..
        }
    ));
    let result = runner
        .act(GameAction::ChooseOption {
            choice: "Shock".into(),
        })
        .expect("name a card before Pithing Needle enters");
    let named_at = result
        .events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::CardNamed { player_id: P1, source_id: Some(source), name }
                    if *source == needle && name == "Shock"
            )
        })
        .expect("raw event retains the naming source");
    let entered_at = result.events.iter().position(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, from: Some(Zone::Hand), to: Zone::Battlefield, .. }
            if *object_id == needle
    )).expect("Pithing Needle becomes public in the same batch");
    assert!(named_at < entered_at);
    assert_eq!(runner.state().objects[&needle].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(result.waiting_for, WaitingFor::Priority { .. }));

    let row = card_naming_row(&result);
    assert_eq!(
        row.segments,
        [
            LogSegment::PlayerName {
                name: "Player 2".into(),
                player_id: P1,
            },
            LogSegment::Text(" names ".into()),
            LogSegment::Text("Shock".into()),
        ],
        "the later public entry cannot retroactively supply the source's name or ID"
    );
    assert_eq!(row.presentation.importance, LogImportance::Context);
}

/// Mirage Mirror becomes a copy of P1's Garth One-Eye, and P0 names Black Lotus with the copied
/// ability, after P1's Murder has destroyed the Mirror if `destroyed`.
fn name_with_a_copy_of_garth(destroyed: bool) -> (ObjectId, ActionResult) {
    let db = crate::support::shared_card_db().expect("committed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mirror = scenario.add_real_card(P0, "Mirage Mirror", Zone::Battlefield, db);
    let garth = scenario.add_real_card(P1, "Garth One-Eye", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Blue); 2]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Black); 3]);
    let mut runner = scenario.build();

    runner.activate(mirror, 0).target_object(garth).resolve();
    assert_eq!(runner.state().objects[&mirror].name, "Garth One-Eye");
    runner
        .act(GameAction::ActivateAbility {
            source_id: mirror,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the copied ability");
    if destroyed {
        runner.act(GameAction::PassPriority).expect("P0 passes");
        runner.cast(murder).target_object(mirror).commit();
        runner.resolve_top();
        let source = &runner.state().objects[&mirror];
        assert_eq!(source.zone, Zone::Graveyard);
        assert_eq!(source.name, "Mirage Mirror");
    }
    assert_eq!(runner.state().stack.len(), 1);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    let prompt = runner.act(GameAction::PassPriority).expect("P1 passes");
    assert!(
        matches!(
            prompt.waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::CardName { .. },
                ..
            }
        ),
        "{:?}",
        prompt.waiting_for
    );
    let named = runner
        .act(GameAction::ChooseOption {
            choice: "Black Lotus".into(),
        })
        .expect("name a card");
    (mirror, named)
}

/// The source ids of the `CardNamed` events.
fn naming_sources(result: &ActionResult) -> Vec<Option<ObjectId>> {
    result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardNamed { source_id, .. } => Some(*source_id),
            _ => None,
        })
        .collect()
}

/// CR 113.7a + CR 400.7: the ability still resolves after its source is destroyed, but the card
/// in the graveyard is a new object, not the Garth One-Eye that had the ability.
#[test]
fn naming_for_a_source_destroyed_in_response_omits_the_source() {
    let (_, named) = name_with_a_copy_of_garth(true);
    assert_eq!(naming_sources(&named), [None]);
    assert_eq!(
        card_naming_row(&named).segments,
        [
            LogSegment::PlayerName {
                name: "Player 1".into(),
                player_id: P0,
            },
            LogSegment::Text(" names ".into()),
            LogSegment::Text("Black Lotus".into()),
        ]
    );
}

#[test]
fn naming_for_a_source_still_on_the_battlefield_names_the_source() {
    let (mirror, named) = name_with_a_copy_of_garth(false);
    assert_eq!(naming_sources(&named), [Some(mirror)]);
    assert_eq!(
        card_naming_row(&named).segments,
        [
            LogSegment::PlayerName {
                name: "Player 1".into(),
                player_id: P0,
            },
            LogSegment::Text(" names ".into()),
            LogSegment::Text("Black Lotus".into()),
            LogSegment::Text(" for ".into()),
            LogSegment::CardName {
                name: "Garth One-Eye".into(),
                object_id: mirror,
            },
        ]
    );
}

/// CR 608.2d + CR 707.2: Nebuchadnezzar has the card named. In the same action Mirrorweave then
/// makes it a Walking Ballista, and it dies as a 0/0 (CR 704.5f). The row names what it was when
/// the card was named.
#[test]
fn naming_keeps_the_sources_name_when_it_becomes_a_copy_and_dies_in_the_same_action() {
    let db = crate::support::shared_card_db().expect("committed card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Nebuchadnezzar", Zone::Battlefield, db);
    let mirrorweave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db);
    let ballista = scenario.add_real_card(P1, "Walking Ballista", Zone::Battlefield, db);
    scenario.with_counter(ballista, CounterType::Plus1Plus1, 1);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 4],
    );
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = [String::from("Shock")].into();

    runner.cast(mirrorweave).target_object(ballista).commit();
    // Stops at the prompt for a card name, with Mirrorweave still on the stack.
    runner.activate(source, 0).x(0).target_player(P1).resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::CardName { .. },
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    for player in [P0, P1] {
        select_priority_passing_mode(runner.state_mut(), player, PriorityPassingMode::AutoPass)
            .expect("Auto-pass");
    }
    let named = runner
        .act(GameAction::ChooseOption {
            choice: "Shock".into(),
        })
        .expect("name a card");

    let named_at = named
        .events
        .iter()
        .position(|event| matches!(event, GameEvent::CardNamed { .. }));
    let died_at = named.events.iter().position(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to: Zone::Graveyard,
                record,
            } if *object_id == source && record.name == "Walking Ballista"
        )
    });
    assert!(
        named_at.is_some() && named_at < died_at,
        "one action holds the naming, then the death: {named_at:?} {died_at:?}"
    );
    assert_eq!(
        card_naming_row(&named).segments,
        [
            LogSegment::PlayerName {
                name: "Player 1".into(),
                player_id: P0,
            },
            LogSegment::Text(" names ".into()),
            LogSegment::Text("Shock".into()),
            LogSegment::Text(" for ".into()),
            LogSegment::CardName {
                name: "Nebuchadnezzar".into(),
                object_id: source,
            },
        ]
    );
}

#[test]
fn no_matching_card_discards_nothing_and_controller_draws() {
    let (mut setup, spell) = setup(&["Opt", "Shock"]);
    cast_naming(&mut setup, spell, "Lightning Bolt");
    let state = setup.runner.state();

    for id in &setup.hand {
        assert_eq!(
            state.objects[id].zone,
            Zone::Hand,
            "nothing may be discarded"
        );
    }
    assert_eq!(
        state.players[0].hand.len(),
        1,
        "\"if they can't\" draws a card"
    );
}

/// CR 201.2a: the naming prompt accepts any casing, so a name typed in a
/// different Unicode case ("éowyn" for "Éowyn") still names that card and the
/// discard must match it rather than falling through to the draw.
#[test]
fn accented_name_typed_in_lowercase_matches_the_card_in_hand() {
    let (mut setup, spell) = setup(&["Opt", "Éowyn, Shieldmaiden"]);
    let (opt, eowyn) = (setup.hand[0], setup.hand[1]);
    cast_naming(&mut setup, spell, "éowyn, shieldmaiden");
    let state = setup.runner.state();

    assert_eq!(state.objects[&eowyn].zone, Zone::Graveyard);
    assert_eq!(state.objects[&opt].zone, Zone::Hand);
    assert_eq!(
        state.players[0].hand.len(),
        0,
        "a discard happened: no draw"
    );
}

#[test]
fn two_matching_cards_prompt_the_discarding_player_to_choose_one() {
    let (mut setup, spell) = setup(&["Opt", "Shock", "Shock"]);
    let (opt, shock_a, shock_b) = (setup.hand[0], setup.hand[1], setup.hand[2]);
    let card_id = setup.runner.state().objects[&spell].card_id;

    let result = setup
        .runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast");
    let mut result = result;
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        result = setup
            .runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target");
    }
    // CR 601.2i: the spell is on the stack; it resolves once priority passes.
    while matches!(result.waiting_for, WaitingFor::Priority { .. }) {
        result = setup.runner.act(GameAction::PassPriority).expect("resolve");
    }
    assert!(
        matches!(result.waiting_for, WaitingFor::NamedChoice { .. }),
        "expected NamedChoice, got {:?}",
        result.waiting_for
    );
    let mut result = setup
        .runner
        .act(GameAction::ChooseOption {
            choice: "Shock".to_string(),
        })
        .expect("name");
    // Resolve the spell if the stack still holds it.
    while matches!(result.waiting_for, WaitingFor::Priority { .. })
        && !setup.runner.state().stack.is_empty()
    {
        result = setup.runner.act(GameAction::PassPriority).expect("pass");
        if let WaitingFor::NamedChoice { .. } = result.waiting_for {
            panic!("unexpected second NamedChoice");
        }
    }

    // CR 701.9b: the discarding player chooses among both same-name cards.
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = &result.waiting_for
    else {
        panic!("expected DiscardChoice, got {:?}", result.waiting_for);
    };
    assert_eq!(*player, P1);
    assert_eq!(*count, 1);
    let mut eligible = cards.clone();
    eligible.sort();
    let mut expected = vec![shock_a, shock_b];
    expected.sort();
    assert_eq!(eligible, expected, "only the Shocks are eligible, not Opt");

    let result = setup
        .runner
        .act(GameAction::SelectCards {
            cards: vec![shock_b],
        })
        .expect("select discard");
    assert!(
        matches!(result.waiting_for, WaitingFor::Priority { .. }),
        "got {:?}",
        result.waiting_for
    );
    let state = setup.runner.state();
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&shock_b].zone, Zone::Graveyard);
    assert_eq!(state.objects[&shock_a].zone, Zone::Hand);
    assert_eq!(state.objects[&opt].zone, Zone::Hand);
    assert_eq!(
        state.players[0].hand.len(),
        0,
        "a discard happened: no draw"
    );
}

/// CR 608.2c + CR 608.2d: When a source that makes a card-name choice resolves
/// multiple times on the same stored object (via Regrowth recursion), each
/// resolution's named-discard restriction must consume that specific
/// resolution's chosen answer rather than the first historical choice stored
/// across past casts.
#[test]
fn recast_on_same_object_via_regrowth_binds_new_chosen_name() {
    let mut scenario = GameScenario::new_n_player(2, 11);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Top Deck 1", "Top Deck 2"]);

    // Opponent has two distinct Opts and one Lightning Bolt (no Shock).
    let opt_a = scenario.add_card_to_hand(P1, "Opt");
    let opt_b = scenario.add_card_to_hand(P1, "Opt");
    let bolt = scenario.add_card_to_hand(P1, "Lightning Bolt");

    let brain_pry = scenario
        .add_spell_to_hand_from_oracle(P0, "Brain Pry", false, BRAIN_PRY)
        .with_mana_cost(ManaCost::zero())
        .id();
    let regrowth = scenario
        .add_spell_to_hand_from_oracle(P0, "Regrowth", false, REGROWTH)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    runner.state_mut().all_card_names = ["Opt", "Shock", "Lightning Bolt"].map(String::from).into();

    let brain_pry_card_id = runner.state().objects[&brain_pry].card_id;

    // --- FIRST CAST: name absent Shock ---
    let mut result = runner
        .act(GameAction::CastSpell {
            object_id: brain_pry,
            card_id: brain_pry_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast 1");
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        result = runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target P1");
    }
    while matches!(result.waiting_for, WaitingFor::Priority { .. }) {
        result = runner
            .act(GameAction::PassPriority)
            .expect("pass to resolution");
    }
    assert!(
        matches!(result.waiting_for, WaitingFor::NamedChoice { .. }),
        "expected NamedChoice on first cast, got {:?}",
        result.waiting_for
    );
    let mut result = runner
        .act(GameAction::ChooseOption {
            choice: "Shock".to_string(),
        })
        .expect("name Shock");
    while matches!(result.waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        result = runner
            .act(GameAction::PassPriority)
            .expect("pass to finish resolution");
    }

    // Reach guards: first cast completed, opponent discarded nothing (no Shock in hand),
    // P0 drew a card via "if they can't", Brain Pry is in graveyard.
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&brain_pry].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&opt_a].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&opt_b].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    assert_eq!(
        runner.state().players[0].hand.len(),
        2, // Regrowth + Top Deck 1
        "first cast draws via 'if they can't'"
    );

    // --- RECURSION: parsed Regrowth returns the same Brain Pry object ---
    let regrowth_card_id = runner.state().objects[&regrowth].card_id;
    let mut result = runner
        .act(GameAction::CastSpell {
            object_id: regrowth,
            card_id: regrowth_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Regrowth");
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        result = runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(brain_pry)],
            })
            .expect("target Brain Pry in graveyard");
    }
    while matches!(result.waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        result = runner
            .act(GameAction::PassPriority)
            .expect("resolve Regrowth");
    }

    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&brain_pry].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&regrowth].zone, Zone::Graveyard);

    // --- SECOND CAST: name Opt ---
    let mut result = runner
        .act(GameAction::CastSpell {
            object_id: brain_pry,
            card_id: brain_pry_card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast 2");
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        result = runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target P1 again");
    }
    while matches!(result.waiting_for, WaitingFor::Priority { .. }) {
        result = runner
            .act(GameAction::PassPriority)
            .expect("pass to resolution 2");
    }
    assert!(
        matches!(result.waiting_for, WaitingFor::NamedChoice { .. }),
        "expected NamedChoice on second cast, got {:?}",
        result.waiting_for
    );
    let mut result = runner
        .act(GameAction::ChooseOption {
            choice: "Opt".to_string(),
        })
        .expect("name Opt");
    while matches!(result.waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        result = runner
            .act(GameAction::PassPriority)
            .expect("pass to prompt");
    }

    // Require the actual mandatory discard prompt containing exactly both Opt IDs.
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards,
        ..
    } = &result.waiting_for
    else {
        panic!("expected DiscardChoice, got {:?}", result.waiting_for);
    };
    assert_eq!(*player, P1);
    assert_eq!(*count, 1);
    let mut eligible = cards.clone();
    eligible.sort();
    let mut expected = vec![opt_a, opt_b];
    expected.sort();
    assert_eq!(
        eligible, expected,
        "discard prompt must contain exactly both Opt IDs, excluding Lightning Bolt"
    );

    // Select one (opt_a)
    let mut result = runner
        .act(GameAction::SelectCards { cards: vec![opt_a] })
        .expect("select opt_a for discard");
    while matches!(result.waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        result = runner
            .act(GameAction::PassPriority)
            .expect("settle priority");
    }

    // Assert only that card discarded, no second draw and settled Priority/empty resolution state.
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&opt_a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&opt_b].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&brain_pry].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().players[0].hand.len(),
        1, // only Top Deck 1 from the first cast; no second draw!
        "mandatory discard succeeded: no second draw"
    );
}
