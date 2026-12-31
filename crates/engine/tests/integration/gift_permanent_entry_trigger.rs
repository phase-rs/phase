//! Gift on a permanent card (#10914): the gift is its own entry trigger.
//!
//! CR 702.174a: "Gift a [something]" is first "As an additional cost to cast
//! this spell, you may choose an opponent." CR 702.174b: on a permanent the
//! second ability is "When this permanent enters, if its gift cost was paid,
//! [effect]." CR 702.174f: "Gift a tapped Fish" means "The chosen player
//! creates a tapped 1/1 blue Fish creature token." CR 113.7a: once triggered,
//! that ability exists on the stack independently of its source, so the
//! promised opponent still gets the Fish after the permanent leaves.
//!
//! Starforged Sword {4}, Artifact — Equipment:
//! "Gift a tapped Fish (You may promise an opponent a gift as you cast this
//! spell. If you do, when it enters, they create a tapped 1/1 blue Fish
//! creature token.)
//! When this Equipment enters, if the gift was promised, attach this Equipment
//! to target creature you control.
//! Equipped creature gets +3/+3 and loses flying.
//! Equip {3}"
//!
//! Octomancer {3}{G}{U}, Creature — Frog Druid: "Gift an Octopus" means "The
//! chosen player creates an 8/8 blue Octopus creature token" (CR 702.174i).
//! The engine has no Octopus gift yet, so the card must neither offer a gift
//! nor deliver some other one (a card draw) in its place.

use engine::database::card_db::CardDatabase;
use engine::database::mtgjson::AtomicCard;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityDefinition, AdditionalCostOrigin, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::keywords::{GiftKind, Keyword};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const STARFORGED_SWORD: &str = "Gift a tapped Fish (You may promise an opponent a gift as you \
cast this spell. If you do, when it enters, they create a tapped 1/1 blue Fish creature token.)\n\
When this Equipment enters, if the gift was promised, attach this Equipment to target creature you \
control.\n\
Equipped creature gets +3/+3 and loses flying.\n\
Equip {3}";

const OCTOMANCER: &str = "Gift an Octopus (You may promise an opponent a gift as you cast this \
spell. If you do, when it enters, they create an 8/8 blue Octopus creature token.)\n\
At the beginning of each end step, create a token that's a copy of target creature token that \
entered the battlefield this turn.";

const KITNAP: &str = "Gift a card (You may promise an opponent a gift as you cast this spell. If \
you do, when it enters, they draw a card.)\n\
Enchant creature\n\
When this Aura enters, tap enchanted creature. If the gift wasn't promised, put three stun \
counters on it.\n\
You control enchanted creature.";

const SCRAPSHOOTER: &str = "Gift a card (You may promise an opponent a gift as you cast this \
spell. If you do, when it enters, they draw a card.)\n\
Reach\n\
When this creature enters, if the gift was promised, destroy target artifact or enchantment an \
opponent controls.";

const ARCHIVAL_WHORL: &str = "Gift a Rhystic Study\n\
Shuffle your hand and graveyard into your library, then draw seven cards. If the gift wasn't \
promised, each other player also shuffles their hand and graveyard into their library, then draws \
seven cards.";

const PERCH_PROTECTION: &str = "Gift an extra turn (You may promise an opponent a gift as you \
cast this spell. If you do, they take an extra turn after this one.)\n\
Create four 2/2 blue Bird creature tokens with flying. If the gift was promised, all permanents \
you control phase out, and until your next turn, your life total can't change and you gain \
protection from everything.\n\
Exile Perch Protection.";

fn card_db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn pool(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&mana_type| ManaUnit::new(mana_type, ObjectId(0), false, vec![]))
        .collect()
}

/// Starforged Sword in P0's hand, built from its verbatim Oracle text with
/// MTGJSON's keyword names through the scenario Oracle pipeline.
fn add_starforged_sword(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_to_hand_from_oracle(P0, "Starforged Sword", STARFORGED_SWORD)
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip", "Gift"], STARFORGED_SWORD)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 4,
        })
        .id()
}

/// What the cast's optional-cost and recipient prompts offered.
#[derive(Default)]
struct CastLog {
    gift_offers: Vec<Option<GiftKind>>,
    gift_recipient_candidates: Vec<Vec<PlayerId>>,
}

/// Casts `spell` as the priority holder and answers the cast's own prompts
/// until the spell is on the stack: the gift is promised to `promise` (or
/// declined when `None`), and each target slot takes the next of `targets`.
fn cast(
    runner: &mut GameRunner,
    spell: ObjectId,
    promise: Option<PlayerId>,
    targets: &[ObjectId],
) -> CastLog {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the spell is castable");
    let mut log = CastLog::default();
    let mut targets = targets.iter();
    for _ in 0..50 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalCostChoice {
                origin, gift_kind, ..
            } => {
                assert_eq!(
                    *origin,
                    AdditionalCostOrigin::Gift,
                    "only a gift is optional"
                );
                log.gift_offers.push(gift_kind.clone());
                GameAction::DecideOptionalCost {
                    index: if promise.is_some() { 0 } else { 1 },
                }
            }
            WaitingFor::ChooseGiftRecipient { candidates, .. } => {
                log.gift_recipient_candidates.push(candidates.clone());
                GameAction::ChooseGiftRecipient {
                    opponent: promise.expect("a recipient is asked for only once promised"),
                }
            }
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(
                    *targets.next().expect("a declared target for each slot"),
                )],
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } => return log,
            other => panic!("unexpected prompt while casting: {other:?}"),
        };
        runner.act(action).expect("the cast advances");
    }
    panic!("the cast never reached priority");
}

/// One priority pass by the current holder.
fn pass(runner: &mut GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected a priority window, got {:?}",
        runner.state().waiting_for
    );
    runner.act(GameAction::PassPriority).expect("pass priority");
}

/// Every player passes in turn order, so the top of the stack resolves.
fn all_pass(runner: &mut GameRunner) {
    for _ in 0..runner.state().players.len() {
        pass(runner);
    }
}

/// The stack entries `source` controls as triggered abilities, top first.
fn triggers_from(runner: &GameRunner, source: ObjectId) -> Vec<Effect> {
    runner
        .state()
        .stack
        .iter()
        .rev()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id, ability, ..
            } if *source_id == source => Some(ability.effect.clone()),
            _ => None,
        })
        .collect()
}

fn is_gift_delivery(effect: &Effect) -> bool {
    matches!(effect, Effect::GiftDelivery { .. })
}

/// The Fish tokens `player` controls on the battlefield.
fn fish_of(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &runner.state().objects[id];
            obj.controller == player && obj.card_types.subtypes.iter().any(|s| s == "Fish")
        })
        .collect()
}

/// CR 702.174f: exactly one tapped 1/1 blue Fish creature token for `player`.
fn assert_one_gift_fish(runner: &GameRunner, player: PlayerId) {
    let fish = fish_of(runner, player);
    let [fish] = fish.as_slice() else {
        panic!("exactly one gift Fish for {player:?}, got {fish:?}");
    };
    let obj = &runner.state().objects[fish];
    assert!(obj.is_token, "CR 702.174f: the Fish is a token");
    assert!(obj.tapped, "CR 702.174f: the Fish enters tapped");
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(1), Some(1))
    );
    assert_eq!(obj.color, vec![ManaColor::Blue]);
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected an empty stack and priority, got {:?} with stack {:?}",
        runner.state().waiting_for,
        runner.state().stack
    );
}

/// P0 casts Starforged Sword with the gift promised to `recipient` and every
/// player passes; returns once the Sword has resolved and its entry triggers
/// are on the stack.
fn cast_promised_sword(runner: &mut GameRunner, sword: ObjectId, recipient: PlayerId) -> CastLog {
    let log = cast(runner, sword, Some(recipient), &[]);
    assert_eq!(
        log.gift_offers,
        vec![Some(GiftKind::TappedFish)],
        "CR 702.174a: the cast offers the gift, typed from its printed line"
    );
    all_pass(runner);
    assert_eq!(
        runner.state().objects[&sword].zone,
        Zone::Battlefield,
        "the Sword resolved onto the battlefield"
    );
    // CR 702.174b + CR 603.3b: the gift is an entry trigger of its own beside
    // the printed attach trigger, so P0 orders the two.
    match &runner.state().waiting_for {
        WaitingFor::OrderTriggers { player, triggers } => {
            assert_eq!(*player, P0);
            assert_eq!(triggers.len(), 2, "two Sword entry triggers: {triggers:?}");
            assert!(triggers.iter().all(|t| t.source_id == sword));
        }
        other => panic!("P0 orders the Sword's two entry triggers, got {other:?}"),
    }
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .expect("order the entry triggers");
    log
}

/// Every player passes until the stack is empty.
fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..20 {
        if runner.state().stack.is_empty() {
            return;
        }
        all_pass(runner);
    }
    panic!("the stack never emptied: {:?}", runner.state().stack);
}

/// P1 answers the gift trigger by casting Disenchant on the Sword; it resolves.
fn disenchant_the_sword(runner: &mut GameRunner, disenchant: ObjectId, sword: ObjectId) {
    // P0 holds priority with the gift trigger on the stack and passes it to P1.
    pass(runner);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 },
        "P1 gets priority with the gift trigger on the stack"
    );
    cast(runner, disenchant, None, &[sword]);
    all_pass(runner);
    assert_eq!(
        runner.state().objects[&sword].zone,
        Zone::Graveyard,
        "reach guard: Disenchant destroyed the Sword before its gift trigger resolved"
    );
}

/// CR 113.7a + CR 702.174b/f: the gift trigger exists independently of the
/// Sword, so destroying the Sword in response still gives the promised Fish.
/// A later entry that was not cast is a new object (CR 400.7) with no gift
/// promised, so it gives nothing.
#[test]
fn starforged_sword_promised_fish_survives_sword_removal_in_response() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = add_starforged_sword(&mut scenario);
    let disenchant = scenario.add_real_card(P1, "Disenchant", Zone::Hand, card_db());
    let brought_back = scenario.add_real_card(P0, "Brought Back", Zone::Hand, card_db());
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::White,
            ManaType::White,
        ]),
    );
    scenario.with_mana_pool(P1, pool(&[ManaType::White, ManaType::White]));
    let mut runner = scenario.build();

    cast_promised_sword(&mut runner, sword, P1);
    // CR 603.3d: P0 controls no creature, so the attach trigger has no legal
    // target and is removed; only the gift trigger is on the stack.
    let triggers = triggers_from(&runner, sword);
    assert!(
        matches!(triggers.as_slice(), [effect] if is_gift_delivery(effect)),
        "only the gift trigger is on the stack: {triggers:?}"
    );
    assert!(
        fish_of(&runner, P1).is_empty(),
        "no Fish before it resolves"
    );

    disenchant_the_sword(&mut runner, disenchant, sword);
    all_pass(&mut runner);

    assert_one_gift_fish(&runner, P1);
    assert!(
        fish_of(&runner, P0).is_empty(),
        "the Fish is the recipient's"
    );
    assert_settled(&runner);

    // The Sword returns without being cast: it is a new object (CR 400.7) with
    // no gift promised, so the gift trigger does not trigger, and P0 still
    // controls no creature for the attach trigger to target (CR 603.3d).
    cast(&mut runner, brought_back, None, &[sword]);
    all_pass(&mut runner);
    let returned = &runner.state().objects[&sword];
    assert_eq!(
        returned.zone,
        Zone::Battlefield,
        "reach guard: it came back"
    );
    assert!(returned.tapped, "Brought Back returns it tapped");
    assert!(
        triggers_from(&runner, sword).is_empty(),
        "an uncast entry triggers nothing: {:?}",
        runner.state().stack
    );
    assert_settled(&runner);
    assert_eq!(fish_of(&runner, P1).len(), 1, "no second Fish");
}

/// CR 702.174a: the recipient is the opponent chosen at cast, latched on the
/// trigger, not whoever is next in turn order or whoever removed the Sword.
#[test]
fn starforged_sword_fish_goes_to_promised_opponent_after_removal_three_players() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let sword = add_starforged_sword(&mut scenario);
    let disenchant = scenario.add_real_card(P1, "Disenchant", Zone::Hand, card_db());
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 4]));
    scenario.with_mana_pool(P1, pool(&[ManaType::White, ManaType::White]));
    let mut runner = scenario.build();

    let log = cast_promised_sword(&mut runner, sword, P2);
    let [candidates] = log.gift_recipient_candidates.as_slice() else {
        panic!("one recipient choice: {:?}", log.gift_recipient_candidates);
    };
    assert!(
        candidates.contains(&P1) && candidates.contains(&P2),
        "both opponents can be chosen: {candidates:?}"
    );

    disenchant_the_sword(&mut runner, disenchant, sword);
    all_pass(&mut runner);

    assert_one_gift_fish(&runner, P2);
    assert!(
        fish_of(&runner, P1).is_empty(),
        "P1 was not promised the gift"
    );
    assert!(fish_of(&runner, P0).is_empty());
    assert_settled(&runner);
}

/// CR 702.174b: the gift is its own entry trigger, separate from the Sword's
/// printed attach trigger, and each does its own thing.
#[test]
fn starforged_sword_promised_cast_triggers_gift_separately() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = add_starforged_sword(&mut scenario);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 4]));
    let mut runner = scenario.build();

    cast_promised_sword(&mut runner, sword, P1);
    let triggers = triggers_from(&runner, sword);
    assert_eq!(triggers.len(), 2, "two entry triggers: {triggers:?}");
    assert_eq!(
        triggers.iter().filter(|e| is_gift_delivery(e)).count(),
        1,
        "one of them is the gift: {triggers:?}"
    );
    assert!(
        fish_of(&runner, P1).is_empty(),
        "no Fish before it resolves"
    );

    all_pass(&mut runner);
    all_pass(&mut runner);

    assert_one_gift_fish(&runner, P1);
    let sword_obj = &runner.state().objects[&sword];
    assert_eq!(sword_obj.attached_to, Some(AttachTarget::Object(bears)));
    let bears_obj = &runner.state().objects[&bears];
    assert_eq!(
        (
            bears_obj.power(Reader::Outside),
            bears_obj.toughness(Reader::Outside)
        ),
        (Some(5), Some(5))
    );
    assert_settled(&runner);
}

/// CR 702.174b: with the gift declined, the gift trigger does not trigger and
/// no Fish is made. The attach trigger is parsed with an ability-level "gift was
/// promised" condition, so it may still go on the stack, but that condition
/// fails and the Sword stays unattached.
#[test]
fn starforged_sword_declined_gift_creates_no_trigger_and_no_fish() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = add_starforged_sword(&mut scenario);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 4]));
    let mut runner = scenario.build();

    let log = cast(&mut runner, sword, None, &[]);
    assert_eq!(
        log.gift_offers,
        vec![Some(GiftKind::TappedFish)],
        "reach guard: the gift was offered"
    );
    all_pass(&mut runner);
    assert_eq!(
        runner.state().objects[&sword].zone,
        Zone::Battlefield,
        "reach guard: the Sword resolved"
    );
    let triggers = triggers_from(&runner, sword);
    assert!(
        !triggers.iter().any(is_gift_delivery),
        "no gift trigger: {triggers:?}"
    );
    resolve_stack(&mut runner);

    assert!(fish_of(&runner, P1).is_empty(), "no Fish");
    assert_eq!(runner.state().objects[&sword].attached_to, None);
    let bears_obj = &runner.state().objects[&bears];
    assert_eq!(
        (
            bears_obj.power(Reader::Outside),
            bears_obj.toughness(Reader::Outside)
        ),
        (Some(2), Some(2))
    );
    assert_settled(&runner);
}

/// CR 702.6a: "Equip [cost]" means "[Cost]: Attach this permanent to target
/// creature you control. Activate only as a sorcery." The gift does not wrap
/// it: it is offered as an activated ability and attaches for {3}.
#[test]
fn starforged_sword_equip_three_attaches_to_a_creature_you_control() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sword = add_starforged_sword(&mut scenario);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
    let rival = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, card_db());
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless; 7]));
    let mut runner = scenario.build();

    cast(&mut runner, sword, None, &[]);
    all_pass(&mut runner);
    resolve_stack(&mut runner);
    assert_settled(&runner);
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);

    let equip = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == sword)
        })
        .expect("Equip is a legal action");
    runner.act(equip).expect("activate Equip");
    // P0's Grizzly Bears is the only creature P0 controls, so it is the only
    // legal target: P1's Grizzly Bears is never offered and the target is
    // chosen without a prompt.
    let equip_targets: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::ActivatedAbility { source_id, ability } if *source_id == sword => {
                Some(ability.targets.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        equip_targets,
        vec![vec![TargetRef::Object(bears)]],
        "Equip targets P0's creature, never P1's {rival:?}"
    );
    assert_eq!(runner.state().players[0].mana_pool.total(), 0, "paid {{3}}");
    all_pass(&mut runner);

    assert_eq!(
        runner.state().objects[&sword].attached_to,
        Some(AttachTarget::Object(bears))
    );
    let bears_obj = &runner.state().objects[&bears];
    assert_eq!(
        (
            bears_obj.power(Reader::Outside),
            bears_obj.toughness(Reader::Outside)
        ),
        (Some(5), Some(5))
    );
    assert_settled(&runner);
}

/// CR 702.174i: the engine has no Octopus gift, so Octomancer offers no gift
/// and its entry gives nothing — no card draw standing in for the Octopus. The
/// gift line stays a coverage gap (`Keyword::Unknown`, reported as unsupported).
#[test]
fn octomancer_cannot_offer_or_deliver_a_gift() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let octomancer = scenario
        .add_creature_to_hand(P0, "Octomancer", 3, 3)
        .with_subtypes(vec!["Frog", "Druid"])
        .from_oracle_text_with_keywords(&["Gift"], OCTOMANCER)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green, ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    scenario.with_library_top(P1, &["Island", "Island", "Island"]);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Blue,
        ]),
    );
    let mut runner = scenario.build();
    let p1_hand = runner.state().players[1].hand.len();
    let p1_library = runner.state().players[1].library.len();

    let log = cast(&mut runner, octomancer, Some(P1), &[]);
    assert!(
        log.gift_offers.is_empty(),
        "no gift is offered: {:?}",
        log.gift_offers
    );
    all_pass(&mut runner);
    while !runner.state().stack.is_empty() {
        all_pass(&mut runner);
    }

    let obj = &runner.state().objects[&octomancer];
    assert_eq!(obj.zone, Zone::Battlefield, "reach guard: it resolved");
    assert_eq!(
        runner.state().players[1].hand.len(),
        p1_hand,
        "P1 drew nothing"
    );
    assert_eq!(runner.state().players[1].library.len(), p1_library);
    assert_settled(&runner);
    assert!(
        !obj.keywords.iter().any(|k| matches!(k, Keyword::Gift(_))),
        "no fabricated gift kind: {:?}",
        obj.keywords
    );
    assert!(
        engine::game::coverage::unimplemented_mechanics(obj)
            .iter()
            .any(|gap| gap == "Keyword: Gift an Octopus"),
        "the gift line stays a coverage gap: {:?}",
        engine::game::coverage::unimplemented_mechanics(obj)
    );
}

/// The production card-data build: MTGJSON's verbatim fields through
/// `build_oracle_face`.
fn face(
    name: &str,
    mana_cost: &str,
    text: &str,
    types: &[&str],
    subtypes: &[&str],
    keywords: &[&str],
    power: Option<&str>,
) -> CardFace {
    let card: AtomicCard = serde_json::from_value(serde_json::json!({
        "name": name,
        "manaCost": mana_cost,
        "colors": [],
        "colorIdentity": [],
        "power": power,
        "toughness": power,
        "text": text,
        "layout": "normal",
        "types": types,
        "subtypes": subtypes,
        "keywords": keywords,
        "manaValue": 0.0,
        "identifiers": {},
    }))
    .expect("an MTGJSON atomic card");
    engine::database::synthesis::build_oracle_face(&card, None)
}

fn gift_kinds(face: &CardFace) -> Vec<GiftKind> {
    face.keywords
        .iter()
        .filter_map(|k| match k {
            Keyword::Gift(kind) => Some(kind.clone()),
            _ => None,
        })
        .collect()
}

fn delivers(def: &AbilityDefinition) -> Option<GiftKind> {
    match &*def.effect {
        Effect::GiftDelivery { kind } => Some(kind.clone()),
        _ => None,
    }
}

fn trigger_deliveries(face: &CardFace) -> Vec<GiftKind> {
    face.triggers
        .iter()
        .filter_map(|t| t.execute.as_deref().and_then(delivers))
        .collect()
}

fn ability_deliveries(face: &CardFace) -> Vec<GiftKind> {
    face.abilities.iter().filter_map(delivers).collect()
}

fn has_gap(face: &CardFace) -> bool {
    face.abilities
        .iter()
        .any(|a| a.effect.unimplemented_description().is_some())
}

/// The precon exporter's verdict: `is_card_playable` over an export round trip,
/// as `compute_coverage` consults it.
fn is_playable(face: &CardFace) -> bool {
    let mut export = serde_json::Map::new();
    export.insert(
        face.name.to_lowercase(),
        serde_json::to_value(face).expect("the face serializes"),
    );
    let db = CardDatabase::from_json_str(&serde_json::Value::Object(export).to_string())
        .expect("the export round-trips");
    engine::database::is_card_playable(&db, &face.name)
}

/// CR 702.174a/b: the gift's effect is defined by the printed [something];
/// MTGJSON's bare "Gift" carries none. A face gets a gift only from a printed
/// line the parser types; an untyped line ("Gift an Octopus", CR 702.174i;
/// "Gift a Rhystic Study") leaves no gift and a `Keyword::Unknown` coverage gap,
/// not a spell instruction.
#[test]
fn gift_kind_comes_only_from_the_printed_gift_line() {
    for (name, printed, cost, text, types, subtypes, power) in [
        (
            "Octomancer",
            "Gift an Octopus",
            "{3}{G}{U}",
            OCTOMANCER,
            &["Creature"][..],
            &["Frog", "Druid"][..],
            Some("3"),
        ),
        (
            "Archival Whorl",
            "Gift a Rhystic Study",
            "{3}{U}{U}",
            ARCHIVAL_WHORL,
            &["Sorcery"][..],
            &[][..],
            None,
        ),
    ] {
        let face = face(name, cost, text, types, subtypes, &["Gift"], power);
        assert!(gift_kinds(&face).is_empty(), "{name}: {:?}", face.keywords);
        assert!(face.additional_cost.is_none(), "{name}: no gift cost");
        assert!(
            trigger_deliveries(&face).is_empty(),
            "{name}: no gift trigger"
        );
        assert!(
            ability_deliveries(&face).is_empty(),
            "{name}: no gift wrapper"
        );
        assert!(
            engine::game::coverage::card_face_gaps(&face).contains(&format!("Keyword:{printed}")),
            "{name}: the gift line stays a coverage gap: {:?}",
            engine::game::coverage::card_face_gaps(&face)
        );
        assert!(
            !has_gap(&face),
            "{name}: the gap is the keyword, not a spell instruction: {:?}",
            face.abilities
        );
        assert!(
            engine::game::coverage::card_face_has_unimplemented_parts(&face),
            "{name}: the untyped Gift keyword is an unimplemented part: {:?}",
            face.keywords
        );
        assert!(
            !is_playable(&face),
            "{name}: precon playability excludes it"
        );
    }

    // The printed line the parser types keeps its gift, including a `Card`
    // kind equal to the MTGJSON placeholder.
    let kitnap = face(
        "Kitnap",
        "{2}{U}{U}",
        KITNAP,
        &["Enchantment"],
        &["Aura"],
        &["Enchant", "Gift"],
        None,
    );
    let scrapshooter = face(
        "Scrapshooter",
        "{1}{G}{G}",
        SCRAPSHOOTER,
        &["Creature"],
        &["Raccoon", "Archer"],
        &["Gift", "Reach"],
        Some("4"),
    );
    for (name, face) in [("Kitnap", &kitnap), ("Scrapshooter", &scrapshooter)] {
        assert_eq!(gift_kinds(face), vec![GiftKind::Card], "{name}");
        assert!(face.additional_cost.is_some(), "{name}: the gift cost");
        assert_eq!(trigger_deliveries(face), vec![GiftKind::Card], "{name}");
        assert!(ability_deliveries(face).is_empty(), "{name}: not wrapped");
    }

    let sword = face(
        "Starforged Sword",
        "{4}",
        STARFORGED_SWORD,
        &["Artifact"],
        &["Equipment"],
        &["Equip", "Gift"],
        None,
    );
    assert_eq!(gift_kinds(&sword), vec![GiftKind::TappedFish]);
    assert_eq!(trigger_deliveries(&sword), vec![GiftKind::TappedFish]);
    assert!(
        ability_deliveries(&sword).is_empty(),
        "Equip is not wrapped"
    );

    // Control: a typed Gift keyword is not an unrecognized one, so these
    // cards stay playable.
    for (name, face) in [
        ("Kitnap", &kitnap),
        ("Scrapshooter", &scrapshooter),
        ("Starforged Sword", &sword),
    ] {
        assert!(
            !engine::game::coverage::card_face_has_unimplemented_parts(face),
            "{name}: a typed Gift is not an unimplemented part"
        );
        assert!(is_playable(face), "{name}: stays playable");
    }

    // CR 702.174j: an instant's gift wraps its first spell ability.
    let perch = face(
        "Perch Protection",
        "{4}{W}{W}",
        PERCH_PROTECTION,
        &["Instant"],
        &[],
        &["Gift"],
        None,
    );
    assert_eq!(gift_kinds(&perch), vec![GiftKind::ExtraTurn]);
    assert_eq!(ability_deliveries(&perch), vec![GiftKind::ExtraTurn]);
}

/// Archival Whorl {3}{U}{U}, Sorcery:
/// "Gift a Rhystic Study
/// Shuffle your hand and graveyard into your library, then draw seven cards. If
/// the gift wasn't promised, each other player also shuffles their hand and
/// graveyard into their library, then draws seven cards."
///
/// The engine has no Rhystic Study gift, so the cast offers none (the gift line
/// stays a coverage gap), and the spell's own instructions still resolve in order
/// (CR 608.2c). With no gift to promise the gift wasn't promised, so the other
/// player's hand-to-library move and seven-card draw resolve too: the same
/// outcome as the caster declining the gift. Only hand and library counts are
/// asserted for the other player: the shuffles make the drawn cards random, and
/// how "each other player" scopes the graveyard move and the shuffle is a
/// separate, pre-existing parser limitation.
#[test]
fn archival_whorl_resolves_both_players_draw_seven_without_offering_its_gift() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let whorl = scenario
        .add_spell_to_hand(P0, "Archival Whorl", false)
        .from_oracle_text_with_keywords(&["Gift"], ARCHIVAL_WHORL)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    scenario.add_card_to_hand(P0, "Old Hand 0");
    scenario.add_card_to_hand(P1, "Old Hand 1a");
    scenario.add_card_to_hand(P1, "Old Hand 1b");
    scenario.with_graveyard(P0, &["Old Graveyard 0"]);
    scenario.with_library_top(
        P0,
        &["A0", "A1", "A2", "A3", "A4", "A5", "A6", "A7", "A8", "A9"],
    );
    scenario.with_library_top(
        P1,
        &["B0", "B1", "B2", "B3", "B4", "B5", "B6", "B7", "B8", "B9"],
    );
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ]),
    );
    let mut runner = scenario.build();

    let log = cast(&mut runner, whorl, None, &[]);
    assert!(
        log.gift_offers.is_empty() && log.gift_recipient_candidates.is_empty(),
        "no gift is offered or asked for: {:?} {:?}",
        log.gift_offers,
        log.gift_recipient_candidates
    );
    all_pass(&mut runner);

    assert_settled(&runner);
    let state = runner.state();
    // P0: the hand and graveyard were shuffled into the 10-card library (12
    // cards), then seven were drawn.
    assert_eq!(state.players[0].hand.len(), 7, "P0 drew seven cards");
    assert_eq!(state.players[0].library.len(), 5);
    assert_eq!(
        state.players[0].graveyard.iter().collect::<Vec<_>>(),
        vec![&whorl],
        "P0's old graveyard went into the library; only the resolved Whorl is left"
    );
    // P1: the hand went into the 10-card library (12 cards), then seven were drawn.
    assert_eq!(state.players[1].hand.len(), 7, "P1 drew seven cards");
    assert_eq!(state.players[1].library.len(), 5);

    // The gift line the engine cannot play stays visible to coverage.
    assert!(
        engine::game::coverage::unimplemented_mechanics(&runner.state().objects[&whorl])
            .iter()
            .any(|gap| gap == "Keyword: Gift a Rhystic Study"),
        "the gift line stays a coverage gap"
    );
}
