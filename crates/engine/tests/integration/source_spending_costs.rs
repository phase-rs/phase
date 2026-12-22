//! Activation costs that spend the ability's own source.
//!
//! The first group (Sandstone Deadfall, Zombie Assassin, Urborg Panther) pins the
//! parser fix: a bare "this <type>" leg after "and" names the source (CR 700.7),
//! so the engine pays it with that object and never offers a choice. Before the
//! fix the leg was an unrestricted filter: Deadfall and Zombie Assassin were
//! refused at announcement, and Urborg Panther asked for a third sacrifice.
//!
//! The remaining tests cover stale `cost_wrong` candidates; Quest for Ancient
//! Secrets tests its trigger only and retains its marker. Their costs already
//! parsed correctly, so they do not fail when the parser fix is reverted; they
//! are release evidence, not parser gains.
//!
//! Every card with rules text is a printed card with verbatim MTGJSON text.
//! Permanents and cards with no text ("Synthetic ...") are fillers only.

use engine::game::casting::activated_ability_definitions;
use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ChosenAttribute, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ORNITHOPTER: &str = "Flying";
const WALKING_ATLAS: &str = "{T}: You may put a land card from your hand onto the battlefield.";
const CODEX_SHREDDER: &str = "{T}: Target player mills a card. (They put the top card of their library into their graveyard.)\n{5}, {T}, Sacrifice this artifact: Return target card from your graveyard to your hand.";
const VISARA_THE_DREADFUL: &str = "Flying\n{T}: Destroy target creature. It can't be regenerated.";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";
const MURDER: &str = "Destroy target creature.";
const SHATTER: &str = "Destroy target artifact.";
const SWORDS_TO_PLOWSHARES: &str =
    "Exile target creature. Its controller gains life equal to its power.";
const ANGELS_MERCY: &str = "You gain 7 life.";
const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const DEADLY_INSECT: &str = "Shroud (This creature can't be the target of spells or abilities.)";
const ARCHIVIST: &str = "{T}: Draw a card.";
const DIVINATION: &str = "Draw two cards.";
const RAISE_DEAD: &str = "Return target creature card from your graveyard to your hand.";
const FERAL_SHADOW: &str = "Flying";
const BREATHSTEALER: &str = "{B}: This creature gets +1/-1 until end of turn.";
const SPIRIT_OF_THE_NIGHT: &str = "Flying, trample, haste, protection from black\nSpirit of the Night has first strike as long as it's attacking.";
const SANDSTONE_DEADFALL: &str =
    "{T}, Sacrifice two lands and this artifact: Destroy target attacking creature.";
const ZOMBIE_ASSASSIN: &str = "{T}, Exile two cards from your graveyard and this creature: Destroy target nonblack creature. It can't be regenerated.";
const RIVER_BOA: &str = "Islandwalk (This creature can't be blocked as long as defending player controls an Island.)\n{G}: Regenerate this creature.";
const URBORG_PANTHER: &str = "{B}, Sacrifice this creature: Destroy target creature blocking it.\nSacrifice a creature named Feral Shadow, a creature named Breathstealer, and this creature: Search your library for a card named Spirit of the Night, put that card onto the battlefield, then shuffle.";
const SUNSPRING_EXPEDITION: &str = "Landfall — Whenever a land you control enters, you may put a quest counter on this enchantment.\nRemove three quest counters from this enchantment and sacrifice it: You gain 8 life.";
const SOUL_STAIR_EXPEDITION: &str = "Landfall — Whenever a land you control enters, you may put a quest counter on this enchantment.\nRemove three quest counters from this enchantment and sacrifice it: Return up to two target creature cards from your graveyard to your hand.";
const IOR_RUIN_EXPEDITION: &str = "Landfall — Whenever a land you control enters, you may put a quest counter on this enchantment.\nRemove three quest counters from this enchantment and sacrifice it: Draw two cards.";
const QUEST_FOR_ANCIENT_SECRETS: &str = "Whenever a card is put into your graveyard from anywhere, you may put a quest counter on this enchantment.\nRemove five quest counters from this enchantment and sacrifice it: Target player shuffles their graveyard into their library.";
const QUEST_FOR_THE_GEMBLADES: &str = "Whenever a creature you control deals combat damage to a creature, you may put a quest counter on this enchantment.\nRemove a quest counter from this enchantment and sacrifice it: Put four +1/+1 counters on target creature.";
const QUEST_FOR_THE_GRAVELORD: &str = "Whenever a creature dies, you may put a quest counter on this enchantment.\nRemove three quest counters from this enchantment and sacrifice it: Create a 5/5 black Zombie Giant creature token.";
const QUEST_FOR_THE_HOLY_RELIC: &str = "Whenever you cast a creature spell, you may put a quest counter on this enchantment.\nRemove five quest counters from this enchantment and sacrifice it: Search your library for an Equipment card, put it onto the battlefield, attach it to a creature you control, then shuffle.";
const GOBLIN_BOMB: &str = "At the beginning of your upkeep, you may flip a coin. If you win the flip, put a fuse counter on this enchantment. If you lose the flip, remove a fuse counter from this enchantment.\nRemove five fuse counters from this enchantment and sacrifice it: It deals 20 damage to target player or planeswalker.";
const HELLION_CRUCIBLE: &str = "{T}: Add {C}.\n{1}{R}, {T}: Put a pressure counter on this land.\n{1}{R}, {T}, Remove two pressure counters from this land and sacrifice it: Create a 4/4 red Hellion creature token with haste. (It can attack and {T} as soon as it comes under your control.)";
const HOURGLASS_OF_THE_LOST: &str = "{T}: Add {W}. Put a time counter on this artifact.\n{T}, Remove X time counters from this artifact and exile it: Return each nonland permanent card with mana value X from your graveyard to the battlefield. Activate only as a sorcery.";
const OMINOUS_SEAS: &str = "Whenever you draw a card, put a foreshadow counter on this enchantment.\nRemove eight foreshadow counters from this enchantment: Create an 8/8 blue Kraken creature token.\nCycling {2} ({2}, Discard this card: Draw a card.)";
const UGIN_THE_SPIRIT_DRAGON: &str = "[+2]: Ugin deals 3 damage to any target.\n[−X]: Exile each permanent with mana value X or less that's one or more colors.\n[−10]: You gain 7 life, draw seven cards, then put up to seven permanent cards from your hand onto the battlefield.";
const TEZZERET_THE_SEEKER: &str = "[+1]: Untap up to two target artifacts.\n[−X]: Search your library for an artifact card with mana value X or less, put it onto the battlefield, then shuffle.\n[−5]: Artifacts you control become artifact creatures with base power and toughness 5/5 until end of turn.";

const REANIMATE: &str = "Put target creature card from a graveyard onto the battlefield under your control. You lose life equal to that card's mana value.";
const LIFE_AND_LIMB: &str = "All Forests and all Saprolings are 1/1 green Saproling creatures and Forest lands in addition to their other types. (They're affected by summoning sickness.)";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const SOL_RING: &str = "{T}: Add {C}{C}.";
const SEAT_OF_THE_SYNOD: &str = "{T}: Add {U}.";
const KITESAIL: &str = "Equipped creature gets +1/+0 and has flying.\nEquip {2} ({2}: Attach to target creature you control. Equip only as a sorcery.)";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s
}

fn act(r: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    r.act(action).expect("public game action").events
}

fn activate_action(source: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn ability(r: &GameRunner, source: ObjectId, wanted: fn(&Effect) -> bool) -> usize {
    activated_ability_definitions(r.state(), source)
        .into_iter()
        .find(|(_, definition)| wanted(definition.effect.as_ref()))
        .map(|(index, _)| index)
        .expect("the printed activated ability must be present")
}

/// Pass priority while something is on the stack, stopping at the first prompt.
fn settle(r: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..40 {
        if r.state().stack.is_empty()
            || !matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        {
            return events;
        }
        events.extend(act(r, GameAction::PassPriority));
    }
    panic!("stack did not settle: {:?}", r.state().waiting_for);
}

/// Drive turns forward, declaring no attackers, until `done` holds.
fn drive_until(r: &mut GameRunner, done: fn(&GameRunner) -> bool) {
    for _ in 0..200 {
        if done(r) {
            return;
        }
        match r.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                act(
                    r,
                    GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    },
                );
            }
            other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!(
        "never reached the wanted point: {:?}",
        r.state().waiting_for
    );
}

fn offers_optional(r: &GameRunner) -> bool {
    matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { .. }
    )
}

/// Answer P0's "you may" prompt and finish resolving.
fn answer_may(r: &mut GameRunner, accept: bool) -> Vec<GameEvent> {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected P0's optional prompt, got {:?}",
        r.state().waiting_for
    );
    let mut events = act(r, GameAction::DecideOptionalEffect { accept });
    events.extend(settle(r));
    events
}

fn assert_quiet(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

/// The legal targets of every slot of the pending announcement.
fn target_slots(r: &GameRunner) -> Vec<Vec<TargetRef>> {
    match &r.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots
            .iter()
            .map(|slot| slot.legal_targets.clone())
            .collect(),
        other => panic!("expected target selection, got {other:?}"),
    }
}

fn choose(r: &mut GameRunner, target: Option<TargetRef>) -> Vec<GameEvent> {
    act(r, GameAction::ChooseTarget { target })
}

fn object(id: ObjectId) -> Option<TargetRef> {
    Some(TargetRef::Object(id))
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort_by_key(|id| id.0);
    ids
}

fn cost_choices(r: &GameRunner) -> (PayCostKind, Vec<ObjectId>, usize) {
    match &r.state().waiting_for {
        WaitingFor::PayCost {
            kind,
            choices,
            count,
            ..
        } => (kind.clone(), sorted(choices.clone()), *count),
        other => panic!("expected a cost choice, got {other:?}"),
    }
}

fn search_choices(r: &GameRunner) -> Vec<ObjectId> {
    match &r.state().waiting_for {
        WaitingFor::SearchChoice { cards, .. } => sorted(cards.clone()),
        other => panic!("expected a search, got {other:?}"),
    }
}

fn zone_choices(r: &GameRunner) -> (Vec<ObjectId>, usize) {
    match &r.state().waiting_for {
        WaitingFor::EffectZoneChoice { cards, count, .. } => (sorted(cards.clone()), *count),
        other => panic!("expected a resolution choice, got {other:?}"),
    }
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn counters(r: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn pt(r: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let obj = &r.state().objects[&id];
    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
}

fn tapped_by(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == id),
    )
}

fn removed(events: &[GameEvent], id: ObjectId, wanted: &CounterType) -> u32 {
    events
        .iter()
        .map(|event| match event {
            GameEvent::CounterRemoved {
                object_id,
                counter_type,
                count,
                ..
            } if *object_id == id && counter_type == wanted => *count,
            _ => 0,
        })
        .sum()
}

fn shuffles(events: &[GameEvent], player: PlayerId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } if *player_id == player
            )
        })
        .count()
}

fn tokens_named(r: &GameRunner, name: &str) -> Vec<ObjectId> {
    r.state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield && obj.name == name)
        .map(|obj| obj.id)
        .collect()
}

fn stock(s: &mut GameScenario, player: PlayerId) {
    s.with_library_top(player, &["Filler A", "Filler B", "Filler C", "Filler D"]);
}

fn mana(kinds: &[ManaType]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

fn blank_artifact(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_artifact_from_oracle(player, "Synthetic Relic", "")
        .id()
}

fn printed_artifact(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    text: &str,
) -> ObjectId {
    s.add_artifact_from_oracle(player, name, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn archivist(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(player, "Archivist", 1, 1, ARCHIVIST)
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .id()
}

/// A printed instant or sorcery in hand.
fn spell(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    is_instant: bool,
    text: &str,
) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

/// Enough of every kind of mana for the printed drivers' costs.
fn fund(s: &mut GameScenario, player: PlayerId) {
    let kinds = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ];
    for _ in 0..12 {
        s.with_mana_pool(player, mana(&kinds));
    }
}

/// Activate a driver's first ability at `target` and resolve what follows.
fn use_on(r: &mut GameRunner, driver: ObjectId, target: TargetRef) -> Vec<GameEvent> {
    let mut events = act(r, activate_action(driver, 0));
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        events.extend(choose(r, Some(target)));
    }
    events.extend(settle(r));
    events
}

/// Activate an untargeted driver and resolve what follows.
fn use_it(r: &mut GameRunner, driver: ObjectId) -> Vec<GameEvent> {
    let mut events = act(r, activate_action(driver, 0));
    events.extend(settle(r));
    events
}

fn ornithopter_in_hand(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_to_hand(player, "Ornithopter", 0, 2)
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER)
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn cast(r: &mut GameRunner, card: ObjectId) -> Vec<GameEvent> {
    let card_id = r.state().objects[&card].card_id;
    act(
        r,
        GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
}

/// Cast a printed spell at `target` and resolve what follows.
fn cast_at(r: &mut GameRunner, card: ObjectId, target: TargetRef) -> Vec<GameEvent> {
    let mut events = cast(r, card);
    if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
        events.extend(choose(r, Some(target)));
    }
    events.extend(settle(r));
    events
}

fn destroyed(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == id),
    )
}

/// The cards `player` drew, in order.
fn drawn_by(events: &[GameEvent], player: PlayerId) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardDrawn {
                player_id,
                object_id,
                ..
            } if *player_id == player => Some(*object_id),
            _ => None,
        })
        .collect()
}

/// Every damage event `source` dealt, as (recipient, amount).
fn damage_from(events: &[GameEvent], source: ObjectId) -> Vec<(TargetRef, u32)> {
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

fn added_mana(events: &[GameEvent], source: ObjectId, wanted: ManaType) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ManaAdded {
                    source_id,
                    mana_type,
                    ..
                } if *source_id == source && *mana_type == wanted
            )
        })
        .count()
}

fn has_core_type(r: &GameRunner, id: ObjectId, wanted: CoreType) -> bool {
    r.state().objects[&id]
        .card_types
        .core_types
        .contains(&wanted)
}

/// Hand the turn to the other player at the current main phase.
fn give_turn(r: &mut GameRunner, player: PlayerId) {
    let state = r.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn play_land(r: &mut GameRunner, land: ObjectId) {
    let card_id = r.state().objects[&land].card_id;
    act(
        r,
        GameAction::PlayLand {
            object_id: land,
            card_id,
        },
    );
    settle(r);
}

/// An enchantment whose paid ability is reached: `source` holds `held` counters,
/// another permanent holds plenty, and the source also holds a wrong kind.
fn counter_board(
    s: &mut GameScenario,
    name: &str,
    cost: &str,
    text: &str,
    kind: &str,
    held: u32,
) -> (ObjectId, ObjectId) {
    // The Cycling line is a keyword, which the builder has to be told about.
    let keywords: &[&str] = if name == "Ominous Seas" {
        &["Cycling"]
    } else {
        &[]
    };
    let source = s
        .add_enchantment_from_oracle(P0, name, text)
        .from_oracle_text_with_keywords(keywords, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    let other = s
        .add_enchantment_from_oracle(P0, "Synthetic Reserve", "")
        .id();
    s.with_counter(source, parse_counter_type(kind), held);
    s.with_counter(source, parse_counter_type("charge"), 9);
    s.with_counter(other, parse_counter_type(kind), 9);
    (source, other)
}

/// CR 118.3: the activation is refused and nothing is spent.
fn assert_refused(r: &mut GameRunner, source: ObjectId, index: usize) {
    let result = r.act(activate_action(source, index));
    assert!(result.is_err(), "activation must be refused: {result:?}");
    assert_eq!(zone(r, source), Zone::Battlefield);
    assert_quiet(r);
}

/// The cost took `count` counters from the source and then the source itself.
fn assert_paid(
    r: &GameRunner,
    events: &[GameEvent],
    source: ObjectId,
    other: ObjectId,
    kind: &str,
    count: u32,
) {
    assert_eq!(removed(events, source, &parse_counter_type(kind)), count);
    assert_eq!(zone(r, source), Zone::Graveyard);
    assert_eq!(zone(r, other), Zone::Battlefield);
    assert_eq!(counters(r, other, &parse_counter_type(kind)), 9);
}

// ---------------------------------------------------------------------------
// Parser fix: the omitted-verb source leg
// ---------------------------------------------------------------------------

/// CR 601.2h + CR 701.21a: two lands are chosen, the Deadfall itself is the
/// third permanent sacrificed, and no other artifact can stand in for it.
/// CR 508.1k + CR 701.8b: any attacking creature is destroyed, whoever controls
/// it.
#[test]
fn sandstone_deadfall_sacrifices_two_chosen_lands_and_itself() {
    let stage = |lands: usize, attacking: PlayerId| {
        let defending = if attacking == P0 { P1 } else { P0 };
        let mut s = table();
        let deadfall = s
            .add_artifact_from_oracle(P0, "Sandstone Deadfall", SANDSTONE_DEADFALL)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
            .id();
        let lands: Vec<ObjectId> = (0..lands)
            .map(|_| s.add_basic_land(P0, ManaColor::White))
            .collect();
        let decoy = blank_artifact(&mut s, P0);
        let opposing_land = s.add_basic_land(P1, ManaColor::Green);
        let first = s.add_vanilla(attacking, 2, 2);
        let second = s.add_vanilla(attacking, 3, 3);
        let idle = s.add_vanilla(attacking, 2, 2);
        let bystander = s.add_vanilla(defending, 2, 2);
        let mut r = s.build();
        if attacking == P1 {
            give_turn(&mut r, P1);
        }
        r.advance_to_combat();
        r.declare_attackers(&[
            (first, AttackTarget::Player(defending)),
            (second, AttackTarget::Player(defending)),
        ])
        .expect("attack declaration");
        if attacking == P1 {
            act(&mut r, GameAction::PassPriority);
        }
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
            "{:?}",
            r.state().waiting_for
        );
        (
            r,
            deadfall,
            lands,
            decoy,
            opposing_land,
            first,
            second,
            [idle, bystander],
        )
    };

    // One land cannot pay "two lands", whatever else is around.
    let (mut r, deadfall, ..) = stage(1, P1);
    assert_refused(&mut r, deadfall, 0);

    for attacking in [P0, P1] {
        let (mut r, deadfall, lands, decoy, opposing_land, first, second, not_attacking) =
            stage(3, attacking);
        let mut events = act(&mut r, activate_action(deadfall, 0));
        let slots = target_slots(&r);
        assert!(slots[0].contains(&TargetRef::Object(first)));
        assert!(slots[0].contains(&TargetRef::Object(second)));
        for creature in not_attacking {
            assert!(!slots[0].contains(&TargetRef::Object(creature)));
        }
        events.extend(choose(&mut r, object(first)));

        assert_eq!(
            cost_choices(&r),
            (PayCostKind::Sacrifice, sorted(lands.clone()), 2)
        );
        events.extend(act(
            &mut r,
            GameAction::SelectCards {
                cards: vec![lands[0], lands[1]],
            },
        ));

        assert_quiet_with_ability_on_stack(&r);
        assert!(tapped_by(&events, deadfall));
        for paid in [deadfall, lands[0], lands[1]] {
            assert_eq!(zone(&r, paid), Zone::Graveyard);
        }
        for kept in [lands[2], decoy, opposing_land] {
            assert_eq!(zone(&r, kept), Zone::Battlefield);
        }

        let resolution = settle(&mut r);
        assert!(destroyed(&resolution, first), "{resolution:?}");
        assert_eq!(zone(&r, first), Zone::Graveyard);
        assert_eq!(zone(&r, second), Zone::Battlefield);
        assert_quiet(&r);
    }
}

fn assert_quiet_with_ability_on_stack(r: &GameRunner) {
    assert_eq!(r.state().stack.len(), 1);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "no further cost choice is owed: {:?}",
        r.state().waiting_for
    );
}

struct ZombieBoard {
    runner: GameRunner,
    zombie: ObjectId,
    graveyard: Vec<ObjectId>,
    opposing_card: ObjectId,
    decoy: ObjectId,
    relic: ObjectId,
    boa: ObjectId,
    black: ObjectId,
    murder: ObjectId,
}

/// River Boa already holds a regeneration shield from its own ability.
fn zombie_board(cards: usize) -> ZombieBoard {
    let mut s = table();
    let zombie = s
        .add_creature_from_oracle(P0, "Zombie Assassin", 3, 2, ZOMBIE_ASSASSIN)
        .with_subtypes(vec!["Zombie", "Assassin"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{B}"))
        .id();
    // The second card is not a creature card: any two cards pay the cost.
    let graveyard: Vec<ObjectId> = (0..cards)
        .map(|index| {
            if index == 1 {
                s.add_artifact_to_graveyard(P0, "Synthetic Relic").id()
            } else {
                s.add_creature_to_graveyard(P0, "Synthetic Card", 1, 1).id()
            }
        })
        .collect();
    let opposing_card = s.add_creature_to_graveyard(P1, "Synthetic Card", 1, 1).id();
    let decoy = s.add_vanilla(P0, 2, 2);
    let relic = blank_artifact(&mut s, P1);
    let boa = s
        .add_creature(P1, "River Boa", 2, 1)
        .from_oracle_text_with_keywords(&["Islandwalk"], RIVER_BOA)
        .with_subtypes(vec!["Snake"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let black = s
        .add_creature(P1, "Synthetic Shade", 2, 2)
        .with_color(vec![ManaColor::Black])
        .id();
    let murder = spell(&mut s, P0, "Murder", "{1}{B}{B}", true, MURDER);
    fund(&mut s, P0);
    s.with_mana_pool(P1, mana(&[ManaType::Green]));
    let mut runner = s.build();
    act(&mut runner, GameAction::PassPriority);
    let regenerate = ability(&runner, boa, |_| true);
    act(&mut runner, activate_action(boa, regenerate));
    settle(&mut runner);
    ZombieBoard {
        runner,
        zombie,
        graveyard,
        opposing_card,
        decoy,
        relic,
        boa,
        black,
        murder,
    }
}

/// CR 701.13a: the Assassin exiles itself from the battlefield, not from the
/// graveyard the other cost cards come from, and only the two cards are chosen.
#[test]
fn zombie_assassin_exiles_two_chosen_cards_and_itself() {
    // Control: the shield does save the Boa from an ordinary destroy.
    let mut control = zombie_board(2);
    let events = cast_at(
        &mut control.runner,
        control.murder,
        TargetRef::Object(control.boa),
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::Regenerated { object_id } if *object_id == control.boa
        )),
        "{events:?}"
    );
    assert!(!destroyed(&events, control.boa));
    assert_eq!(zone(&control.runner, control.boa), Zone::Battlefield);

    // One card cannot pay "two cards".
    let mut short = zombie_board(1);
    assert_refused(&mut short.runner, short.zombie, 0);

    // Exactly two cards is enough, one of them not a creature card.
    let mut exact = zombie_board(2);
    act(&mut exact.runner, activate_action(exact.zombie, 0));
    choose(&mut exact.runner, object(exact.boa));
    if matches!(exact.runner.state().waiting_for, WaitingFor::PayCost { .. }) {
        act(
            &mut exact.runner,
            GameAction::SelectCards {
                cards: exact.graveyard.clone(),
            },
        );
    }
    assert_quiet_with_ability_on_stack(&exact.runner);
    for paid in [exact.zombie, exact.graveyard[0], exact.graveyard[1]] {
        assert_eq!(zone(&exact.runner, paid), Zone::Exile);
    }
    let events = settle(&mut exact.runner);
    assert!(destroyed(&events, exact.boa), "{events:?}");

    let ZombieBoard {
        mut runner,
        zombie,
        graveyard,
        opposing_card,
        decoy,
        relic,
        boa,
        black,
        ..
    } = zombie_board(3);
    let mut events = act(&mut runner, activate_action(zombie, 0));
    let slots = target_slots(&runner);
    assert!(slots[0].contains(&TargetRef::Object(boa)));
    assert!(slots[0].contains(&TargetRef::Object(decoy)));
    assert!(!slots[0].contains(&TargetRef::Object(black)));
    assert!(!slots[0].contains(&TargetRef::Object(relic)));
    events.extend(choose(&mut runner, object(boa)));

    let (_, choices, count) = cost_choices(&runner);
    assert_eq!((choices, count), (sorted(graveyard.clone()), 2));
    events.extend(act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![graveyard[1], graveyard[2]],
        },
    ));

    assert_quiet_with_ability_on_stack(&runner);
    assert!(tapped_by(&events, zombie));
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            object_id,
            from: Some(Zone::Battlefield),
            to: Zone::Exile,
            ..
        } if *object_id == zombie
    )));
    for paid in [zombie, graveyard[1], graveyard[2]] {
        assert_eq!(zone(&runner, paid), Zone::Exile);
    }
    for kept in [graveyard[0], opposing_card] {
        assert_eq!(zone(&runner, kept), Zone::Graveyard);
    }
    assert_eq!(zone(&runner, decoy), Zone::Battlefield);

    // CR 701.19c: "It can't be regenerated."
    let resolution = settle(&mut runner);
    assert!(destroyed(&resolution, boa), "{resolution:?}");
    assert_eq!(zone(&runner, boa), Zone::Graveyard);
    assert_quiet(&runner);
}

struct PantherBoard {
    runner: GameRunner,
    panther: ObjectId,
    shadows: Vec<ObjectId>,
    breathstealers: Vec<ObjectId>,
    unrelated: ObjectId,
    spirit: ObjectId,
    search: usize,
}

fn panther_board(shadows: usize, breathstealers: usize) -> PantherBoard {
    let mut s = table();
    let panther = s
        .add_creature_from_oracle(P0, "Urborg Panther", 2, 2, URBORG_PANTHER)
        .with_subtypes(vec!["Nightstalker", "Cat"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id();
    let shadows = (0..shadows)
        .map(|_| {
            s.add_creature_from_oracle(P0, "Feral Shadow", 2, 1, "")
                .from_oracle_text_with_keywords(&["Flying"], FERAL_SHADOW)
                .with_subtypes(vec!["Nightstalker"])
                .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
                .id()
        })
        .collect();
    let breathstealer = |s: &mut GameScenario, player: PlayerId| {
        s.add_creature_from_oracle(player, "Breathstealer", 2, 2, BREATHSTEALER)
            .with_subtypes(vec!["Nightstalker"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
            .id()
    };
    let breathstealers = (0..breathstealers)
        .map(|_| breathstealer(&mut s, P0))
        .collect();
    let unrelated = s.add_vanilla(P0, 1, 1);
    breathstealer(&mut s, P1);
    s.add_card_to_library_top(P0, "Synthetic Card");
    let spirit = s
        .add_creature_to_library_top(P0, "Spirit of the Night", 6, 5)
        .from_oracle_text_with_keywords(
            &["Flying", "Trample", "Haste", "Protection"],
            SPIRIT_OF_THE_NIGHT,
        )
        .as_legendary()
        .with_subtypes(vec!["Demon", "Spirit"])
        .with_mana_cost(parse_mtgjson_mana_cost("{6}{B}{B}{B}"))
        .id();
    let runner = s.build();
    let search = ability(&runner, panther, |effect| {
        matches!(effect, Effect::SearchLibrary { .. })
    });
    PantherBoard {
        runner,
        panther,
        shadows,
        breathstealers,
        unrelated,
        spirit,
        search,
    }
}

/// CR 601.2h: the two named creatures are chosen one leg at a time, then the
/// Panther itself is paid with no third choice. This covers the search ability
/// only, not the card's first ability.
#[test]
fn urborg_panther_sacrifices_both_named_creatures_and_itself() {
    for (shadows, breathstealers) in [(2, 0), (0, 2)] {
        let mut short = panther_board(shadows, breathstealers);
        assert_refused(&mut short.runner, short.panther, short.search);
    }

    for find in [true, false] {
        let PantherBoard {
            mut runner,
            panther,
            shadows,
            breathstealers,
            unrelated,
            spirit,
            search,
        } = panther_board(2, 2);
        act(&mut runner, activate_action(panther, search));
        let (kind, choices, count) = cost_choices(&runner);
        assert_eq!(
            (kind, choices, count),
            (PayCostKind::Sacrifice, sorted(shadows.clone()), 1)
        );
        act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![shadows[0]],
            },
        );
        // CR 601.2h: the first leg is paid before the second is asked for.
        assert_eq!(zone(&runner, shadows[0]), Zone::Graveyard);
        let (_, choices, count) = cost_choices(&runner);
        assert_eq!((choices, count), (sorted(breathstealers.clone()), 1));
        let wrong = runner.act(GameAction::SelectCards {
            cards: vec![unrelated],
        });
        assert!(wrong.is_err(), "{wrong:?}");
        act(
            &mut runner,
            GameAction::SelectCards {
                cards: vec![breathstealers[0]],
            },
        );

        assert_quiet_with_ability_on_stack(&runner);
        for paid in [panther, shadows[0], breathstealers[0]] {
            assert_eq!(zone(&runner, paid), Zone::Graveyard);
        }
        for kept in [shadows[1], breathstealers[1], unrelated] {
            assert_eq!(zone(&runner, kept), Zone::Battlefield);
        }

        let mut events = settle(&mut runner);
        assert_eq!(search_choices(&runner), vec![spirit]);
        let cards = if find { vec![spirit] } else { vec![] };
        events.extend(act(&mut runner, GameAction::SelectCards { cards }));
        events.extend(settle(&mut runner));
        let expected = if find {
            Zone::Battlefield
        } else {
            Zone::Library
        };
        assert_eq!(zone(&runner, spirit), expected);
        assert_eq!(shuffles(&events, P0), 1);
        assert_quiet(&runner);
    }
}

// ---------------------------------------------------------------------------
// Landfall expeditions
// ---------------------------------------------------------------------------

/// CR 603.2 + CR 603.5: only a land entering under your control offers the
/// optional quest counter.
fn assert_landfall(name: &str, cost: &str, text: &str) {
    let stage = || {
        let mut s = table();
        stock(&mut s, P0);
        stock(&mut s, P1);
        let source = s
            .add_enchantment_from_oracle(P0, name, text)
            .with_mana_cost(parse_mtgjson_mana_cost(cost))
            .id();
        let land = s
            .add_land_to_hand(P0, "Plains")
            .as_basic()
            .with_subtypes(vec!["Plains"])
            .id();
        let opposing = s
            .add_land_to_hand(P1, "Forest")
            .as_basic()
            .with_subtypes(vec!["Forest"])
            .id();
        let creature = ornithopter_in_hand(&mut s, P0);
        let atlas = s
            .add_creature_from_oracle(P0, "Walking Atlas", 1, 1, WALKING_ATLAS)
            .as_artifact_creature()
            .with_subtypes(vec!["Construct"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id();
        (s.build(), source, land, opposing, creature, atlas)
    };
    let quest = parse_counter_type("quest");

    for accept in [true, false] {
        let (mut r, source, land, ..) = stage();
        play_land(&mut r, land);
        answer_may(&mut r, accept);
        assert_eq!(counters(&r, source, &quest), u32::from(accept));
        assert_quiet(&r);
    }

    let (mut r, source, _, _, creature, _) = stage();
    cast(&mut r, creature);
    settle(&mut r);
    assert_eq!(zone(&r, creature), Zone::Battlefield);
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);

    // A land put onto the battlefield by an effect also counts.
    let (mut r, source, land, .., atlas) = stage();
    act(&mut r, activate_action(atlas, 0));
    settle(&mut r);
    for _ in 0..4 {
        if zone(&r, land) == Zone::Battlefield {
            break;
        }
        match r.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                act(&mut r, GameAction::DecideOptionalEffect { accept: true });
            }
            WaitingFor::EffectZoneChoice { .. } => {
                act(&mut r, GameAction::SelectCards { cards: vec![land] });
            }
            other => panic!("unexpected prompt from Walking Atlas: {other:?}"),
        }
        settle(&mut r);
    }
    assert_eq!(zone(&r, land), Zone::Battlefield);
    answer_may(&mut r, true);
    assert_eq!(counters(&r, source, &quest), 1);

    let (mut r, source, _, opposing, ..) = stage();
    give_turn(&mut r, P1);
    play_land(&mut r, opposing);
    assert_eq!(zone(&r, opposing), Zone::Battlefield);
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);

    let extra = || {
        let mut s = table();
        let source = s
            .add_enchantment_from_oracle(P0, name, text)
            .with_mana_cost(parse_mtgjson_mana_cost(cost))
            .id();
        let reanimate = spell(&mut s, P0, "Reanimate", "{B}", false, REANIMATE);
        let arbor = s
            .add_creature_to_graveyard(P1, "Dryad Arbor", 1, 1)
            .as_land()
            .as_creature()
            .with_subtypes(vec!["Forest", "Dryad"])
            .with_color(vec![ManaColor::Green])
            .id();
        let saproling = s
            .add_creature(P0, "Synthetic Saproling", 1, 1)
            .with_subtypes(vec!["Saproling"])
            .id();
        let limb = s
            .add_enchantment_to_hand_from_oracle(P0, "Life and Limb", LIFE_AND_LIMB)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}"))
            .id();
        let land = s
            .add_land_to_hand(P0, "Plains")
            .as_basic()
            .with_subtypes(vec!["Plains"])
            .id();
        fund(&mut s, P0);
        (s.build(), source, reanimate, arbor, saproling, limb, land)
    };

    // A nonbasic land another player owns, entering under your control.
    let (mut r, source, reanimate, arbor, ..) = extra();
    cast_at(&mut r, reanimate, TargetRef::Object(arbor));
    assert_eq!(zone(&r, arbor), Zone::Battlefield);
    assert_eq!(r.state().objects[&arbor].owner, P1);
    assert_eq!(r.state().objects[&arbor].controller, P0);
    assert!(has_core_type(&r, arbor, CoreType::Land));
    answer_may(&mut r, true);
    assert_eq!(counters(&r, source, &quest), 1);

    // A permanent already on the battlefield that becomes a land did not enter.
    let (mut r, source, _, _, saproling, limb, land) = extra();
    assert!(!has_core_type(&r, saproling, CoreType::Land));
    cast(&mut r, limb);
    settle(&mut r);
    assert!(has_core_type(&r, saproling, CoreType::Land));
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);
    play_land(&mut r, land);
    answer_may(&mut r, true);
    assert_eq!(counters(&r, source, &quest), 1);
}

#[test]
fn sunspring_expedition_landfall_counts_only_your_lands() {
    assert_landfall("Sunspring Expedition", "{W}", SUNSPRING_EXPEDITION);
}

#[test]
fn sunspring_expedition_spends_three_counters_and_itself_for_eight_life() {
    let stage = |held: u32| {
        let mut s = table();
        let (source, other) = counter_board(
            &mut s,
            "Sunspring Expedition",
            "{W}",
            SUNSPRING_EXPEDITION,
            "quest",
            held,
        );
        let land = s
            .add_land_to_hand(P0, "Plains")
            .as_basic()
            .with_subtypes(vec!["Plains"])
            .id();
        (s.build(), source, other, land)
    };
    let (mut r, source, ..) = stage(2);
    let index = ability(&r, source, |e| matches!(e, Effect::GainLife { .. }));
    assert_refused(&mut r, source, index);

    // Five counters after the land: the cost takes three, not all of them.
    let (mut r, source, other, land) = stage(4);
    play_land(&mut r, land);
    answer_may(&mut r, true);
    let (mine, theirs) = (r.life(P0), r.life(P1));
    let mut events = act(&mut r, activate_action(source, index));
    assert_paid(&r, &events, source, other, "quest", 3);
    events.extend(settle(&mut r));
    assert_eq!((r.life(P0), r.life(P1)), (mine + 8, theirs));
    assert_quiet(&r);
}

#[test]
fn soul_stair_expedition_landfall_counts_only_your_lands() {
    assert_landfall("Soul Stair Expedition", "{B}", SOUL_STAIR_EXPEDITION);
}

/// CR 601.2c: "up to two target creature cards from your graveyard".
#[test]
fn soul_stair_expedition_returns_up_to_two_of_your_creature_cards() {
    let stage = |held: u32| {
        let mut s = table();
        let (source, other) = counter_board(
            &mut s,
            "Soul Stair Expedition",
            "{B}",
            SOUL_STAIR_EXPEDITION,
            "quest",
            held,
        );
        let cards: Vec<ObjectId> = (0..3)
            .map(|_| s.add_creature_to_graveyard(P0, "Synthetic Card", 1, 1).id())
            .collect();
        let relic = s.add_artifact_to_graveyard(P0, "Synthetic Relic").id();
        let theirs = s.add_creature_to_graveyard(P1, "Synthetic Card", 1, 1).id();
        (s.build(), source, other, cards, [relic, theirs])
    };
    let (mut r, source, ..) = stage(2);
    let index = ability(&r, source, |e| matches!(e, Effect::ChangeZone { .. }));
    assert_refused(&mut r, source, index);

    for wanted in [0_usize, 1, 2] {
        let (mut r, source, other, cards, ineligible) = stage(5);
        let mut events = act(&mut r, activate_action(source, index));
        let slots = target_slots(&r);
        assert_eq!(slots.len(), 2, "no third target may be announced");
        let expected: Vec<TargetRef> = cards.iter().map(|&id| TargetRef::Object(id)).collect();
        for slot in &slots {
            assert_eq!(slot.len(), expected.len());
            assert!(expected.iter().all(|card| slot.contains(card)));
        }
        let three = r.act(GameAction::SelectTargets {
            targets: expected.clone(),
        });
        assert!(three.is_err(), "{three:?}");
        for card in ineligible {
            let wrong = r.act(GameAction::SelectTargets {
                targets: vec![expected[0].clone(), TargetRef::Object(card)],
            });
            assert!(wrong.is_err(), "{wrong:?}");
        }
        if wanted == 2 {
            events.extend(act(
                &mut r,
                GameAction::SelectTargets {
                    targets: expected[..2].to_vec(),
                },
            ));
        } else {
            for &card in cards.iter().take(wanted) {
                events.extend(choose(&mut r, object(card)));
            }
            while matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                events.extend(choose(&mut r, None));
            }
        }
        assert_paid(&r, &events, source, other, "quest", 3);
        settle(&mut r);
        for (slot, &card) in cards.iter().enumerate() {
            let expected = if slot < wanted {
                Zone::Hand
            } else {
                Zone::Graveyard
            };
            assert_eq!(zone(&r, card), expected);
        }
        assert_quiet(&r);
    }
}

#[test]
fn ior_ruin_expedition_landfall_counts_only_your_lands() {
    assert_landfall("Ior Ruin Expedition", "{1}{U}", IOR_RUIN_EXPEDITION);
}

#[test]
fn ior_ruin_expedition_spends_three_counters_and_itself_to_draw_two() {
    let stage = |held: u32| {
        let mut s = table();
        let (source, other) = counter_board(
            &mut s,
            "Ior Ruin Expedition",
            "{1}{U}",
            IOR_RUIN_EXPEDITION,
            "quest",
            held,
        );
        let third = s.add_card_to_library_top(P0, "Third Card");
        let second = s.add_card_to_library_top(P0, "Second Card");
        let first = s.add_card_to_library_top(P0, "First Card");
        let land = s
            .add_land_to_hand(P0, "Plains")
            .as_basic()
            .with_subtypes(vec!["Plains"])
            .id();
        (s.build(), source, other, [first, second, third], land)
    };
    let (mut r, source, ..) = stage(2);
    let index = ability(&r, source, |e| matches!(e, Effect::Draw { .. }));
    assert_refused(&mut r, source, index);

    let (mut r, source, other, cards, land) = stage(4);
    play_land(&mut r, land);
    answer_may(&mut r, true);
    let events = act(&mut r, activate_action(source, index));
    assert_paid(&r, &events, source, other, "quest", 3);
    let resolution = settle(&mut r);
    assert_eq!(drawn_by(&resolution, P0), vec![cards[0], cards[1]]);
    assert_eq!(zone(&r, cards[0]), Zone::Hand);
    assert_eq!(zone(&r, cards[1]), Zone::Hand);
    assert_eq!(zone(&r, cards[2]), Zone::Library);
    assert_quiet(&r);
}

// ---------------------------------------------------------------------------
// Quests
// ---------------------------------------------------------------------------

/// CR 400.3: "a card is put into your graveyard from anywhere" reads the owner,
/// and a token is not a card (CR 111.6).
#[test]
fn quest_for_ancient_secrets_counts_only_cards_put_into_your_graveyard() {
    let mut s = table();
    stock(&mut s, P0);
    stock(&mut s, P1);
    let quest_source = s
        .add_enchantment_from_oracle(P0, "Quest for Ancient Secrets", QUEST_FOR_ANCIENT_SECRETS)
        .with_mana_cost(parse_mtgjson_mana_cost("{U}"))
        .id();
    let mill_you = printed_artifact(&mut s, P0, "Codex Shredder", "{1}", CODEX_SHREDDER);
    let mill_them = printed_artifact(&mut s, P0, "Codex Shredder", "{1}", CODEX_SHREDDER);
    let mill_declined = printed_artifact(&mut s, P0, "Codex Shredder", "{1}", CODEX_SHREDDER);
    // A permanent's ability, so no spell of yours reaches your graveyard.
    let visara = s
        .add_creature_from_oracle(P0, "Visara the Dreadful", 5, 5, "")
        .from_oracle_text_with_keywords(&["Flying"], VISARA_THE_DREADFUL)
        .as_legendary()
        .with_subtypes(vec!["Gorgon"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{B}{B}{B}"))
        .id();
    let stolen = s
        .add_creature(P0, "Synthetic Stolen", 2, 2)
        .controlled_by(P1)
        .id();
    let token = s.add_vanilla(P0, 1, 1);
    let mut r = s.build();
    r.state_mut()
        .objects
        .get_mut(&token)
        .expect("token")
        .is_token = true;
    let quest = parse_counter_type("quest");

    use_on(&mut r, mill_them, TargetRef::Player(P1));
    assert_quiet(&r);
    use_on(&mut r, mill_declined, TargetRef::Player(P0));
    answer_may(&mut r, false);
    assert_eq!(counters(&r, quest_source, &quest), 0);
    use_on(&mut r, mill_you, TargetRef::Player(P0));
    answer_may(&mut r, true);
    assert_eq!(counters(&r, quest_source, &quest), 1);
    use_on(&mut r, visara, TargetRef::Object(token));
    assert_quiet(&r);
    r.state_mut()
        .objects
        .get_mut(&visara)
        .expect("Visara")
        .tapped = false;
    use_on(&mut r, visara, TargetRef::Object(stolen));
    answer_may(&mut r, true);
    assert_eq!(counters(&r, quest_source, &quest), 2);
}

/// Run one attack to the postcombat main phase, answering every quest prompt
/// with `accept`, and report how many there were.
fn fight(
    r: &mut GameRunner,
    attacker: ObjectId,
    defender: PlayerId,
    blockers: &[(ObjectId, ObjectId)],
    accept: bool,
) -> usize {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .expect("attack declaration");
    let mut prompts = 0;
    for _ in 0..60 {
        if r.state().phase == Phase::PostCombatMain {
            return prompts;
        }
        match r.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(blockers).expect("block declaration");
            }
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                prompts += 1;
                act(r, GameAction::DecideOptionalEffect { accept });
            }
            other => panic!("unexpected prompt in combat: {other:?}"),
        }
    }
    panic!("combat did not finish: {:?}", r.state().waiting_for);
}

/// CR 510.2: only combat damage dealt by your creature to a creature counts,
/// whether it attacks or blocks.
#[test]
fn quest_for_the_gemblades_counts_your_combat_damage_to_creatures() {
    let stage = |attacker_power: i32| {
        let mut s = table();
        stock(&mut s, P0);
        stock(&mut s, P1);
        let source = s
            .add_enchantment_from_oracle(P0, "Quest for the Gemblades", QUEST_FOR_THE_GEMBLADES)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let attacker = s.add_vanilla(P0, attacker_power, 5);
        let blocker = s.add_vanilla(P1, 1, 5);
        let sorcerer = s
            .add_creature_from_oracle(P0, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
            .with_subtypes(vec!["Human", "Wizard", "Sorcerer"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
            .id();
        // A powerless opposing attacker for your creature to block.
        let raider = s.add_vanilla(P1, 0, 5);
        let guard = s.add_vanilla(P0, 1, 5);
        (
            s.build(),
            source,
            attacker,
            blocker,
            sorcerer,
            raider,
            guard,
        )
    };
    let quest = parse_counter_type("quest");

    for accept in [true, false] {
        let (mut r, source, attacker, blocker, ..) = stage(1);
        assert_eq!(
            fight(&mut r, attacker, P1, &[(blocker, attacker)], accept),
            1
        );
        assert_eq!(counters(&r, source, &quest), u32::from(accept));
    }

    // Your blocker deals the damage.
    let (mut r, source, _, _, _, raider, guard) = stage(1);
    give_turn(&mut r, P1);
    assert_eq!(fight(&mut r, raider, P0, &[(guard, raider)], true), 1);
    assert_eq!(counters(&r, source, &quest), 1);

    // Only the other player's creature deals damage.
    let (mut r, source, attacker, blocker, ..) = stage(0);
    assert_eq!(fight(&mut r, attacker, P1, &[(blocker, attacker)], true), 0);
    assert_eq!(counters(&r, source, &quest), 0);

    // Combat damage to a player.
    let (mut r, source, attacker, ..) = stage(1);
    assert_eq!(fight(&mut r, attacker, P1, &[], true), 0);
    assert_eq!(counters(&r, source, &quest), 0);

    // Noncombat damage to a creature.
    let (mut r, source, _, blocker, sorcerer, ..) = stage(1);
    let events = use_on(&mut r, sorcerer, TargetRef::Object(blocker));
    assert_eq!(
        damage_from(&events, sorcerer),
        vec![(TargetRef::Object(blocker), 1)]
    );
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);
}

#[test]
fn quest_for_the_gemblades_spends_one_counter_and_itself_for_four_counters() {
    let stage = |held: u32| {
        let mut s = table();
        let (source, other) = counter_board(
            &mut s,
            "Quest for the Gemblades",
            "{1}{G}",
            QUEST_FOR_THE_GEMBLADES,
            "quest",
            held,
        );
        let mine = s.add_vanilla(P0, 2, 2);
        let theirs = s.add_vanilla(P1, 2, 2);
        (s.build(), source, other, mine, theirs)
    };
    let (mut r, source, ..) = stage(0);
    let index = ability(&r, source, |e| matches!(e, Effect::PutCounter { .. }));
    assert_refused(&mut r, source, index);

    let (mut r, source, other, mine, theirs) = stage(3);
    let mut events = act(&mut r, activate_action(source, index));
    let slots = target_slots(&r);
    assert!(slots[0].contains(&TargetRef::Object(theirs)));
    assert!(!slots[0].contains(&TargetRef::Object(other)));
    events.extend(choose(&mut r, object(mine)));
    assert_paid(&r, &events, source, other, "quest", 1);
    settle(&mut r);
    assert_eq!(counters(&r, mine, &CounterType::Plus1Plus1), 4);
    assert_eq!(counters(&r, theirs, &CounterType::Plus1Plus1), 0);
    assert_eq!(pt(&r, mine), (Some(6), Some(6)));
    assert_eq!(pt(&r, theirs), (Some(2), Some(2)));
    assert_quiet(&r);
}

/// CR 700.4: any creature going from the battlefield to a graveyard counts.
#[test]
fn quest_for_the_gravelord_counts_any_creature_dying() {
    let mut s = table();
    let source = s
        .add_enchantment_from_oracle(P0, "Quest for the Gravelord", QUEST_FOR_THE_GRAVELORD)
        .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
        .id();
    let destroy_mine = spell(&mut s, P0, "Murder", "{1}{B}{B}", true, MURDER);
    let destroy_theirs = spell(&mut s, P0, "Murder", "{1}{B}{B}", true, MURDER);
    let destroy_declined = spell(&mut s, P0, "Murder", "{1}{B}{B}", true, MURDER);
    let destroy_token = spell(&mut s, P0, "Murder", "{1}{B}{B}", true, MURDER);
    let alarm = spell(
        &mut s,
        P0,
        "Raise the Alarm",
        "{1}{W}",
        true,
        RAISE_THE_ALARM,
    );
    let shredder = printed_artifact(&mut s, P0, "Codex Shredder", "{1}", CODEX_SHREDDER);
    let milled = s
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let break_artifact = spell(&mut s, P0, "Shatter", "{1}{R}", true, SHATTER);
    let banish = spell(
        &mut s,
        P0,
        "Swords to Plowshares",
        "{W}",
        true,
        SWORDS_TO_PLOWSHARES,
    );
    fund(&mut s, P0);
    let spare = blank_artifact(&mut s, P1);
    let mine = s.add_vanilla(P0, 2, 2);
    let theirs = s.add_vanilla(P1, 2, 2);
    let declined = s.add_vanilla(P1, 2, 2);
    let exiled = s.add_vanilla(P1, 2, 2);
    let mut r = s.build();
    let quest = parse_counter_type("quest");

    cast_at(&mut r, break_artifact, TargetRef::Object(spare));
    assert_eq!(zone(&r, spare), Zone::Graveyard);
    assert_quiet(&r);
    cast_at(&mut r, banish, TargetRef::Object(exiled));
    assert_eq!(zone(&r, exiled), Zone::Exile);
    assert_quiet(&r);
    cast_at(&mut r, destroy_declined, TargetRef::Object(declined));
    answer_may(&mut r, false);
    assert_eq!(counters(&r, source, &quest), 0);
    cast_at(&mut r, destroy_mine, TargetRef::Object(mine));
    answer_may(&mut r, true);
    cast_at(&mut r, destroy_theirs, TargetRef::Object(theirs));
    answer_may(&mut r, true);
    assert_eq!(counters(&r, source, &quest), 2);

    // A creature card put into a graveyard from the library did not die.
    use_on(&mut r, shredder, TargetRef::Player(P0));
    assert_eq!(zone(&r, milled), Zone::Graveyard);
    assert_quiet(&r);
    assert_eq!(counters(&r, source, &quest), 2);

    // A creature token dies too.
    cast(&mut r, alarm);
    settle(&mut r);
    let soldiers = tokens_named(&r, "Soldier");
    assert_eq!(soldiers.len(), 2);
    cast_at(&mut r, destroy_token, TargetRef::Object(soldiers[0]));
    assert_eq!(tokens_named(&r, "Soldier"), {
        let mut left = soldiers.clone();
        left.remove(0);
        left
    });
    answer_may(&mut r, true);
    assert_eq!(counters(&r, source, &quest), 3);
}

#[test]
fn quest_for_the_gravelord_spends_three_counters_and_itself_for_a_zombie_giant() {
    let stage = |held: u32| {
        let mut s = table();
        let (source, other) = counter_board(
            &mut s,
            "Quest for the Gravelord",
            "{B}",
            QUEST_FOR_THE_GRAVELORD,
            "quest",
            held,
        );
        (s.build(), source, other)
    };
    let (mut r, source, _) = stage(2);
    let index = ability(&r, source, |e| matches!(e, Effect::Token { .. }));
    assert_refused(&mut r, source, index);

    let (mut r, source, other) = stage(5);
    let mut events = act(&mut r, activate_action(source, index));
    assert_paid(&r, &events, source, other, "quest", 3);
    events.extend(settle(&mut r));
    let created = events
        .iter()
        .filter(|event| matches!(event, GameEvent::TokenCreated { .. }))
        .count();
    assert_eq!(created, 1);
    assert_eq!(
        r.state()
            .objects
            .values()
            .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield)
            .count(),
        1
    );
    let tokens = tokens_named(&r, "Zombie Giant");
    assert_eq!(tokens.len(), 1);
    let token = &r.state().objects[&tokens[0]];
    assert_eq!(token.controller, P0);
    assert_eq!(token.color, vec![ManaColor::Black]);
    assert_eq!(token.card_types.core_types, vec![CoreType::Creature]);
    let mut subtypes = token.card_types.subtypes.clone();
    subtypes.sort();
    assert_eq!(subtypes, vec!["Giant", "Zombie"]);
    assert_eq!(pt(&r, tokens[0]), (Some(5), Some(5)));
    assert_quiet(&r);
}

/// CR 603.2: only your creature spells count, and they count when cast.
#[test]
fn quest_for_the_holy_relic_counts_your_creature_spells() {
    let stage = || {
        let mut s = table();
        let source = s
            .add_enchantment_from_oracle(P0, "Quest for the Holy Relic", QUEST_FOR_THE_HOLY_RELIC)
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mine = ornithopter_in_hand(&mut s, P0);
        let theirs = ornithopter_in_hand(&mut s, P1);
        let instant = spell(&mut s, P0, "Angel's Mercy", "{2}{W}{W}", true, ANGELS_MERCY);
        let raise = spell(&mut s, P0, "Zombify", "{3}{B}", false, ZOMBIFY);
        fund(&mut s, P0);
        let buried = s.add_creature_to_graveyard(P0, "Synthetic Card", 1, 1).id();
        (s.build(), source, mine, theirs, instant, raise, buried)
    };
    let quest = parse_counter_type("quest");

    for accept in [true, false] {
        let (mut r, source, mine, ..) = stage();
        cast(&mut r, mine);
        settle(&mut r);
        assert_eq!(zone(&r, mine), Zone::Stack, "the trigger resolves first");
        answer_may(&mut r, accept);
        assert_eq!(counters(&r, source, &quest), u32::from(accept));
    }

    let (mut r, source, _, _, instant, ..) = stage();
    cast(&mut r, instant);
    settle(&mut r);
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);

    let (mut r, source, .., raise, buried) = stage();
    cast_at(&mut r, raise, TargetRef::Object(buried));
    assert_eq!(zone(&r, buried), Zone::Battlefield);
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);

    let (mut r, source, _, theirs, ..) = stage();
    give_turn(&mut r, P1);
    cast(&mut r, theirs);
    settle(&mut r);
    assert_eq!(zone(&r, theirs), Zone::Battlefield);
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);

    // A creature spell that is not an artifact counts; an artifact spell that
    // is not a creature does not.
    let mut s = table();
    let source = s
        .add_enchantment_from_oracle(P0, "Quest for the Holy Relic", QUEST_FOR_THE_HOLY_RELIC)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
        .id();
    let bears = s
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let ring = s
        .add_artifact_to_hand_from_oracle(P0, "Sol Ring", SOL_RING)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
        .id();
    fund(&mut s, P0);
    let mut r = s.build();
    cast(&mut r, ring);
    settle(&mut r);
    assert_eq!(zone(&r, ring), Zone::Battlefield);
    assert_eq!(counters(&r, source, &quest), 0);
    assert_quiet(&r);
    cast(&mut r, bears);
    settle(&mut r);
    answer_may(&mut r, true);
    assert_eq!(counters(&r, source, &quest), 1);
}

/// CR 701.3a: the found Equipment is attached to a creature chosen on
/// resolution. Nothing is targeted, so a creature with shroud may be chosen.
/// CR 608.2c + CR 701.24a: the library is shuffled after the attachment.
#[test]
fn quest_for_the_holy_relic_fetches_and_attaches_an_equipment() {
    let stage = |held: u32, creatures: bool| {
        let mut s = table();
        let (source, other) = counter_board(
            &mut s,
            "Quest for the Holy Relic",
            "{W}",
            QUEST_FOR_THE_HOLY_RELIC,
            "quest",
            held,
        );
        s.add_card_to_library_top(P0, "Synthetic Filler");
        s.add_creature_to_library_top(P0, "Synthetic Trinket", 0, 0)
            .as_artifact();
        let splitter = s
            .add_creature_to_library_top(P0, "Bonesplitter", 0, 0)
            .from_oracle_text_with_keywords(&["Equip"], BONESPLITTER)
            .as_artifact()
            .with_subtypes(vec!["Equipment"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .id();
        let kite = s
            .add_creature_to_library_top(P0, "Kitesail", 0, 0)
            .from_oracle_text_with_keywords(&["Equip"], KITESAIL)
            .as_artifact()
            .with_subtypes(vec!["Equipment"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id();
        let mine = if creatures {
            let plain = s.add_vanilla(P0, 2, 2);
            let shrouded = s
                .add_creature_from_oracle(P0, "Deadly Insect", 6, 1, "")
                .from_oracle_text_with_keywords(&["Shroud"], DEADLY_INSECT)
                .with_subtypes(vec!["Insect"])
                .with_mana_cost(parse_mtgjson_mana_cost("{4}{G}"))
                .id();
            vec![plain, shrouded]
        } else {
            vec![]
        };
        s.add_vanilla(P1, 2, 2);
        (s.build(), source, other, [splitter, kite], mine)
    };
    let (mut r, source, ..) = stage(4, true);
    let index = ability(&r, source, |e| matches!(e, Effect::SearchLibrary { .. }));
    assert_refused(&mut r, source, index);

    let (mut r, source, other, equipment, mine) = stage(7, true);
    let mut events = act(&mut r, activate_action(source, index));
    assert_paid(&r, &events, source, other, "quest", 5);
    events.extend(settle(&mut r));
    assert_eq!(search_choices(&r), sorted(equipment.to_vec()));
    // Not the card an automatic first pick would take.
    let (found, left) = match &r.state().waiting_for {
        WaitingFor::SearchChoice { cards, .. } => (cards[1], cards[0]),
        other => panic!("expected a search, got {other:?}"),
    };
    events.extend(act(&mut r, GameAction::SelectCards { cards: vec![found] }));
    assert_eq!(zone_choices(&r).0, sorted(mine.clone()));
    assert_eq!(zone(&r, found), Zone::Battlefield);
    assert_eq!(r.state().objects[&found].attached_to, None);
    assert_eq!(shuffles(&events, P0), 0);
    events.extend(act(
        &mut r,
        GameAction::SelectCards {
            cards: vec![mine[1]],
        },
    ));
    events.extend(settle(&mut r));
    assert_eq!(zone(&r, found), Zone::Battlefield);
    assert_eq!(zone(&r, left), Zone::Library);
    assert_eq!(
        r.state().objects[&found].attached_to,
        Some(AttachTarget::Object(mine[1]))
    );
    assert_eq!(shuffles(&events, P0), 1);
    let attached = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::Attached { attachment_id, .. } if *attachment_id == found
            )
        })
        .expect("the Equipment was attached");
    let shuffled = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::PlayerPerformedAction {
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                }
            )
        })
        .expect("the library was shuffled");
    assert!(attached < shuffled, "{events:?}");
    assert_quiet(&r);

    // With no creature the Equipment still arrives, and failing to find still
    // shuffles (CR 701.23b).
    for find in [true, false] {
        let (mut r, source, _, equipment, _) = stage(5, false);
        let mut events = act(&mut r, activate_action(source, index));
        events.extend(settle(&mut r));
        let cards = if find { vec![equipment[0]] } else { vec![] };
        events.extend(act(&mut r, GameAction::SelectCards { cards }));
        events.extend(settle(&mut r));
        let expected = if find {
            Zone::Battlefield
        } else {
            Zone::Library
        };
        assert_eq!(zone(&r, equipment[0]), expected);
        assert_eq!(r.state().objects[&equipment[0]].attached_to, None);
        assert_eq!(shuffles(&events, P0), 1);
        assert_quiet(&r);
    }
}

// ---------------------------------------------------------------------------
// Goblin Bomb
// ---------------------------------------------------------------------------

/// CR 705.2: the fuse counter follows the flip result, on your upkeep only.
#[test]
fn goblin_bomb_flips_on_your_upkeep_and_moves_fuse_counters() {
    let fuse = parse_counter_type("fuse");
    let stage = |seed: u64, held: u32| {
        let mut s = GameScenario::new_n_player(2, seed);
        s.at_phase(Phase::PreCombatMain);
        stock(&mut s, P0);
        stock(&mut s, P1);
        let source = s
            .add_enchantment_from_oracle(P0, "Goblin Bomb", GOBLIN_BOMB)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
            .id();
        s.with_counter(source, parse_counter_type("fuse"), held);
        let mut r = s.build();
        // The first upkeep reached is P1's; the first prompt must be on P0's.
        drive_until(&mut r, offers_optional);
        assert_eq!(r.state().active_player, P0);
        assert_eq!(r.state().phase, Phase::Upkeep);
        (r, source)
    };

    let (mut r, source) = stage(0, 2);
    let events = answer_may(&mut r, false);
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::CoinFlipped { .. })));
    assert_eq!(counters(&r, source, &fuse), 2);

    let mut seen = [false, false];
    for seed in 0..32 {
        for held in [2_u32, 0] {
            let (mut r, source) = stage(seed, held);
            let events = answer_may(&mut r, true);
            let won = events
                .iter()
                .find_map(|event| match event {
                    GameEvent::CoinFlipped { won, .. } => Some(*won),
                    _ => None,
                })
                .expect("a coin was flipped");
            let expected = if won {
                held + 1
            } else {
                held.saturating_sub(1)
            };
            assert_eq!(counters(&r, source, &fuse), expected);
            seen[usize::from(won)] = true;
        }
    }
    assert_eq!(seen, [true, true], "both flip results must be exercised");
}

#[test]
fn goblin_bomb_spends_five_counters_and_itself_for_twenty_damage() {
    let stage = |held: u32| {
        let mut s = table();
        s.with_life(P1, 30);
        let (source, other) =
            counter_board(&mut s, "Goblin Bomb", "{1}{R}", GOBLIN_BOMB, "fuse", held);
        let walker = s
            .add_planeswalker_from_oracle(P1, "Synthetic Walker", "Jace", 25, "")
            .id();
        let creature = s.add_vanilla(P1, 2, 2);
        (s.build(), source, other, walker, creature)
    };
    let (mut r, source, ..) = stage(4);
    let index = ability(&r, source, |e| matches!(e, Effect::DealDamage { .. }));
    assert_refused(&mut r, source, index);

    for at_walker in [false, true] {
        let (mut r, source, other, walker, creature) = stage(6);
        let mut events = act(&mut r, activate_action(source, index));
        let slots = target_slots(&r);
        assert!(slots[0].contains(&TargetRef::Player(P0)));
        assert!(!slots[0].contains(&TargetRef::Object(creature)));
        let target = if at_walker {
            TargetRef::Object(walker)
        } else {
            TargetRef::Player(P1)
        };
        events.extend(choose(&mut r, Some(target.clone())));
        assert_paid(&r, &events, source, other, "fuse", 5);
        events.extend(settle(&mut r));
        assert_eq!(damage_from(&events, source), vec![(target, 20)]);
        if at_walker {
            assert_eq!(counters(&r, walker, &CounterType::Loyalty), 5);
            assert_eq!(r.life(P1), 30);
        } else {
            assert_eq!(r.life(P1), 10);
        }
        assert_quiet(&r);
    }
}

// ---------------------------------------------------------------------------
// Hellion Crucible
// ---------------------------------------------------------------------------

/// CR 605.1a + CR 702.10b: mana ability, pressure counters, hasty token.
#[test]
fn hellion_crucible_makes_mana_pressure_and_a_hasty_hellion() {
    let pressure = parse_counter_type("pressure");
    let stage = |held: u32, pool: &[ManaType]| {
        let mut s = table();
        let land = s
            .add_land_from_oracle(P0, "Hellion Crucible", HELLION_CRUCIBLE)
            .id();
        let other = s.add_land(P0, "Synthetic Reserve").id();
        s.with_counter(land, parse_counter_type("pressure"), held);
        s.with_counter(other, parse_counter_type("pressure"), 9);
        s.with_mana_pool(P0, mana(pool));
        (s.build(), land, other)
    };
    let red: &[ManaType] = &[ManaType::Red, ManaType::Colorless];

    let (mut r, land, _) = stage(0, &[]);
    let tap_for_mana = ability(&r, land, |e| matches!(e, Effect::Mana { .. }));
    let add_pressure = ability(&r, land, |e| matches!(e, Effect::PutCounter { .. }));
    let make_token = ability(&r, land, |e| matches!(e, Effect::Token { .. }));
    let events = act(&mut r, activate_action(land, tap_for_mana));
    assert_quiet(&r);
    assert!(r.state().objects[&land].tapped);
    assert_eq!(added_mana(&events, land, ManaType::Colorless), 1);
    assert_eq!(r.state().players[0].mana_pool.total(), 1);
    assert_eq!(
        r.state().players[0]
            .mana_pool
            .count_color(ManaType::Colorless),
        1
    );
    assert_eq!(counters(&r, land, &pressure), 0);

    let (mut r, land, _) = stage(1, &[ManaType::Colorless, ManaType::Colorless]);
    assert_refused(&mut r, land, add_pressure);

    let (mut r, land, _) = stage(1, red);
    assert_refused(&mut r, land, make_token);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    act(&mut r, activate_action(land, add_pressure));
    assert!(r.state().objects[&land].tapped);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    settle(&mut r);
    assert_eq!(counters(&r, land, &pressure), 2);
    assert_quiet(&r);

    let (mut r, land, _) = stage(2, &[ManaType::Colorless, ManaType::Colorless]);
    assert_refused(&mut r, land, make_token);

    let (mut r, land, other) = stage(2, red);
    assert_eq!(r.state().players[0].mana_pool.total(), 2);
    let mut events = act(&mut r, activate_action(land, make_token));
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    assert!(tapped_by(&events, land));
    assert_paid(&r, &events, land, other, "pressure", 2);
    events.extend(settle(&mut r));
    let tokens = tokens_named(&r, "Hellion");
    assert_eq!(tokens.len(), 1);
    let token = &r.state().objects[&tokens[0]];
    assert_eq!(token.controller, P0);
    assert_eq!(token.color, vec![ManaColor::Red]);
    assert_eq!(token.card_types.subtypes, vec!["Hellion"]);
    assert!(token.card_types.core_types.contains(&CoreType::Creature));
    assert_eq!(pt(&r, tokens[0]), (Some(4), Some(4)));
    assert_quiet(&r);
    r.advance_to_combat();
    r.declare_attackers(&[(tokens[0], AttackTarget::Player(P1))])
        .expect("haste lets the new Hellion attack");
}

// ---------------------------------------------------------------------------
// Hourglass of the Lost
// ---------------------------------------------------------------------------

struct HourglassBoard {
    runner: GameRunner,
    hourglass: ObjectId,
    zero: ObjectId,
    one: ObjectId,
    two: [ObjectId; 2],
    three: ObjectId,
    others: [ObjectId; 3],
    thopter: ObjectId,
}

fn hourglass_board(phase: Phase) -> HourglassBoard {
    let mut s = GameScenario::new();
    s.at_phase(phase);
    let hourglass = s
        .add_artifact_from_oracle(P0, "Hourglass of the Lost", HOURGLASS_OF_THE_LOST)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    s.with_counter(hourglass, parse_counter_type("time"), 3);
    let zero = s
        .add_artifact_to_graveyard(P0, "Synthetic Zero")
        .with_mana_cost(ManaCost::zero())
        .id();
    let one = s
        .add_creature_to_graveyard(P0, "Synthetic One", 1, 1)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
        .id();
    let creature = s
        .add_creature_to_graveyard(P0, "Synthetic Two", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let artifact = s
        .add_artifact_to_graveyard(P0, "Synthetic Relic")
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let three = s
        .add_creature_to_graveyard(P0, "Synthetic Three", 3, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}"))
        .id();
    let land = s
        .add_land_to_graveyard(P0, "Plains")
        .as_basic()
        .with_subtypes(vec!["Plains"])
        .id();
    let instant = s
        .add_spell_to_graveyard(P0, "Synthetic Insight", true)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let opposing = s
        .add_creature_to_graveyard(P1, "Synthetic Two", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    // A free creature spell to put something on the stack.
    let thopter = ornithopter_in_hand(&mut s, P0);
    HourglassBoard {
        thopter,
        runner: s.build(),
        hourglass,
        zero,
        one,
        two: [creature, artifact],
        three,
        others: [land, instant, opposing],
    }
}

/// CR 107.3a: the announced X is both the counters removed and the mana value
/// returned.
#[test]
fn hourglass_of_the_lost_gains_time_and_returns_mana_value_x() {
    let time = parse_counter_type("time");
    let HourglassBoard {
        mut runner,
        hourglass,
        ..
    } = hourglass_board(Phase::PreCombatMain);
    let tap_for_mana = ability(&runner, hourglass, |e| matches!(e, Effect::Mana { .. }));
    let recall = ability(&runner, hourglass, |e| {
        matches!(e, Effect::ChangeZoneAll { .. })
    });
    let events = act(&mut runner, activate_action(hourglass, tap_for_mana));
    assert_quiet(&runner);
    assert!(tapped_by(&events, hourglass));
    assert_eq!(added_mana(&events, hourglass, ManaType::White), 1);
    assert_eq!(counters(&runner, hourglass, &time), 4);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::White),
        1
    );

    // "Activate only as a sorcery."
    let mut upkeep = hourglass_board(Phase::Upkeep);
    assert_refused(&mut upkeep.runner, upkeep.hourglass, recall);

    let mut opposing_main = hourglass_board(Phase::PreCombatMain);
    give_turn(&mut opposing_main.runner, P1);
    act(&mut opposing_main.runner, GameAction::PassPriority);
    assert!(matches!(
        opposing_main.runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_refused(&mut opposing_main.runner, opposing_main.hourglass, recall);

    let mut busy = hourglass_board(Phase::PreCombatMain);
    cast(&mut busy.runner, busy.thopter);
    assert_quiet_with_ability_on_stack(&busy.runner);
    let early = busy.runner.act(activate_action(busy.hourglass, recall));
    assert!(early.is_err(), "{early:?}");
    assert_eq!(zone(&busy.runner, busy.hourglass), Zone::Battlefield);
    assert_eq!(counters(&busy.runner, busy.hourglass, &time), 3);
    assert!(!busy.runner.state().objects[&busy.hourglass].tapped);

    for x in [2_u32, 0] {
        let board = hourglass_board(Phase::PreCombatMain);
        let (mut r, hourglass) = (board.runner, board.hourglass);
        act(&mut r, activate_action(hourglass, recall));
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::ChooseXValue { max: 3, .. }
            ),
            "{:?}",
            r.state().waiting_for
        );
        assert!(r.act(GameAction::ChooseX { value: 4 }).is_err());
        let events = act(&mut r, GameAction::ChooseX { value: x });
        assert!(tapped_by(&events, hourglass));
        assert_eq!(removed(&events, hourglass, &time), x);
        assert_eq!(zone(&r, hourglass), Zone::Exile);
        settle(&mut r);
        let returned: Vec<ObjectId> = if x == 2 {
            board.two.to_vec()
        } else {
            vec![board.zero]
        };
        let all = [
            board.zero,
            board.one,
            board.two[0],
            board.two[1],
            board.three,
            board.others[0],
            board.others[1],
            board.others[2],
        ];
        for card in all {
            let expected = if returned.contains(&card) {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            };
            assert_eq!(zone(&r, card), expected, "X = {x}, card {card:?}");
        }
        assert_quiet(&r);
    }
}

// ---------------------------------------------------------------------------
// Ominous Seas
// ---------------------------------------------------------------------------

/// CR 121.1: one counter for each card you draw, none for the other player's
/// draws or for a card that reaches your hand without being drawn.
#[test]
fn ominous_seas_counts_each_card_you_draw() {
    let foreshadow = parse_counter_type("foreshadow");
    let mut s = table();
    stock(&mut s, P0);
    stock(&mut s, P1);
    let seas = s
        .add_enchantment_from_oracle(P0, "Ominous Seas", OMINOUS_SEAS)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id();
    let one = archivist(&mut s, P0);
    let them = archivist(&mut s, P1);
    let two = spell(&mut s, P0, "Divination", "{2}{U}", false, DIVINATION);
    let regrow = spell(&mut s, P0, "Raise Dead", "{B}", false, RAISE_DEAD);
    fund(&mut s, P0);
    let buried = s.add_creature_to_graveyard(P0, "Synthetic Card", 1, 1).id();
    // A second copy stays in hand through every draw.
    let spare = s
        .add_enchantment_to_hand_from_oracle(P0, "Ominous Seas", OMINOUS_SEAS)
        .from_oracle_text_with_keywords(&["Cycling"], OMINOUS_SEAS)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id();
    let mut r = s.build();

    // The other player draws.
    act(&mut r, GameAction::PassPriority);
    let theirs = use_it(&mut r, them);
    assert_eq!(drawn_by(&theirs, P1).len(), 1);
    cast_at(&mut r, regrow, TargetRef::Object(buried));
    assert_eq!(zone(&r, buried), Zone::Hand);
    assert_eq!(counters(&r, seas, &foreshadow), 0);
    let mut events = use_it(&mut r, one);
    assert_eq!(drawn_by(&events, P0).len(), 1);
    assert_eq!(counters(&r, seas, &foreshadow), 1);
    events.extend(cast(&mut r, two));
    events.extend(settle(&mut r));
    assert_eq!(drawn_by(&events, P0).len(), 3);
    assert_eq!(counters(&r, seas, &foreshadow), 3);
    let triggered = |source: ObjectId| {
        events.iter().any(|event| {
            matches!(
                event,
                GameEvent::AbilityTriggered { source_id, .. } if *source_id == source
            )
        })
    };
    assert!(triggered(seas), "{events:?}");
    assert!(!triggered(spare), "{events:?}");
    assert_eq!(zone(&r, spare), Zone::Hand);
    assert_eq!(counters(&r, spare, &foreshadow), 0);
    assert_quiet(&r);
}

#[test]
fn ominous_seas_spends_eight_counters_for_a_kraken_and_cycles() {
    let foreshadow = parse_counter_type("foreshadow");
    let stage = |held: u32| {
        let mut s = table();
        let (seas, other) = counter_board(
            &mut s,
            "Ominous Seas",
            "{1}{U}",
            OMINOUS_SEAS,
            "foreshadow",
            held,
        );
        let top = s.add_card_to_library_top(P0, "Synthetic Card");
        let in_hand = s
            .add_enchantment_to_hand_from_oracle(P0, "Ominous Seas", OMINOUS_SEAS)
            .from_oracle_text_with_keywords(&["Cycling"], OMINOUS_SEAS)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
            .id();
        s.with_mana_pool(P0, mana(&[ManaType::Colorless, ManaType::Colorless]));
        (s.build(), seas, other, in_hand, top)
    };
    let (mut r, seas, ..) = stage(7);
    let kraken = ability(&r, seas, |e| matches!(e, Effect::Token { .. }));
    assert_refused(&mut r, seas, kraken);

    let (mut r, seas, other, ..) = stage(9);
    let events = act(&mut r, activate_action(seas, kraken));
    assert_eq!(removed(&events, seas, &foreshadow), 8);
    assert_eq!(counters(&r, seas, &foreshadow), 1);
    assert_eq!(zone(&r, seas), Zone::Battlefield);
    assert_eq!(counters(&r, other, &foreshadow), 9);
    settle(&mut r);
    let tokens = tokens_named(&r, "Kraken");
    assert_eq!(tokens.len(), 1);
    let token = &r.state().objects[&tokens[0]];
    assert_eq!(token.controller, P0);
    assert_eq!(token.color, vec![ManaColor::Blue]);
    assert_eq!(token.card_types.core_types, vec![CoreType::Creature]);
    assert_eq!(token.card_types.subtypes, vec!["Kraken"]);
    assert_eq!(pt(&r, tokens[0]), (Some(8), Some(8)));
    assert_quiet(&r);

    let (mut r, seas, _, in_hand, top) = stage(0);
    let cycle = ability(&r, in_hand, |e| matches!(e, Effect::Draw { .. }));
    assert_eq!(
        r.state().objects[&seas].abilities[cycle].activation_zone,
        Some(Zone::Hand)
    );
    let battlefield = r.act(activate_action(seas, cycle));
    assert!(battlefield.is_err(), "{battlefield:?}");
    let mut events = act(&mut r, activate_action(in_hand, cycle));
    assert_eq!(zone(&r, in_hand), Zone::Graveyard);
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    events.extend(settle(&mut r));
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::Discarded { object_id, .. } if *object_id == in_hand
        )),
        "{events:?}"
    );
    assert_eq!(drawn_by(&events, P0), vec![top]);
    assert_eq!(zone(&r, top), Zone::Hand);
    assert_eq!(counters(&r, seas, &foreshadow), 1);
    assert_quiet(&r);
}

// ---------------------------------------------------------------------------
// Ugin, the Spirit Dragon
// ---------------------------------------------------------------------------

fn ugin(s: &mut GameScenario, loyalty: u32) -> ObjectId {
    s.add_planeswalker_from_oracle(
        P0,
        "Ugin, the Spirit Dragon",
        "Ugin",
        loyalty,
        UGIN_THE_SPIRIT_DRAGON,
    )
    .as_legendary()
    .with_mana_cost(parse_mtgjson_mana_cost("{8}"))
    .id()
}

/// Turn a filler into a Siege battle, as `rules/battle.rs` does.
fn make_into_siege(r: &mut GameRunner, id: ObjectId, protector: PlayerId, defense: u32) {
    let obj = r.state_mut().objects.get_mut(&id).expect("permanent");
    obj.card_types.core_types.clear();
    obj.card_types.core_types.push(CoreType::Battle);
    obj.card_types.subtypes = vec!["Siege".to_string()];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(None);
    obj.set_toughness(None);
    obj.set_copiable_base_power(None);
    obj.set_copiable_base_toughness(None);
    obj.set_defense(Some(defense));
    obj.base_defense = Some(defense);
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

/// CR 606.3 + CR 606.4: +2 deals 3 damage to any target, once per turn.
#[test]
fn ugin_the_spirit_dragon_plus_two_deals_three_damage() {
    let mut s = table();
    let walker = ugin(&mut s, 7);
    let creature = s.add_vanilla(P1, 2, 5);
    let jace = s
        .add_planeswalker_from_oracle(P1, "Synthetic Walker", "Jace", 3, "")
        .id();
    let siege = s.add_creature(P1, "Synthetic Siege", 0, 0).id();
    let relic = blank_artifact(&mut s, P1);
    let mut r = s.build();
    make_into_siege(&mut r, siege, P0, 4);
    let bolt = ability(&r, walker, |e| matches!(e, Effect::DealDamage { .. }));
    let life = r.life(P1);
    act(&mut r, activate_action(walker, bolt));
    let slots = target_slots(&r);
    assert!(slots[0].contains(&TargetRef::Object(creature)));
    assert!(slots[0].contains(&TargetRef::Object(jace)));
    assert!(slots[0].contains(&TargetRef::Object(siege)));
    assert!(!slots[0].contains(&TargetRef::Object(relic)));
    assert!(slots[0].contains(&TargetRef::Player(P0)));
    choose(&mut r, Some(TargetRef::Player(P1)));
    let events = settle(&mut r);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt { source_id, amount: 3, .. } if *source_id == walker
    )));
    assert_eq!(r.life(P1), life - 3);
    assert_eq!(counters(&r, walker, &CounterType::Loyalty), 9);
    let again = r.act(activate_action(walker, bolt));
    assert!(again.is_err(), "{again:?}");
}

/// CR 107.3a: -X exiles each colored permanent with mana value X or less.
#[test]
fn ugin_the_spirit_dragon_minus_x_exiles_colored_permanents() {
    for x in [3_u32, 0] {
        let mut s = table();
        let walker = ugin(&mut s, 7);
        let mine = s
            .add_creature(P0, "Synthetic Green", 2, 2)
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
            .id();
        let theirs = s
            .add_creature(P1, "Synthetic Red", 2, 2)
            .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
            .id();
        let big = s
            .add_creature(P1, "Synthetic Big", 4, 4)
            .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
            .id();
        let colorless = s
            .add_creature(P1, "Synthetic Golem", 1, 1)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .id();
        let speck = s
            .add_creature(P1, "Synthetic Speck", 1, 1)
            .with_color(vec![ManaColor::Red])
            .id();
        let charter = s
            .add_enchantment_from_oracle(P1, "Synthetic Charter", "")
            .with_mana_cost(parse_mtgjson_mana_cost("{W}{U}"))
            .id();
        let mut r = s.build();
        let exile = ability(&r, walker, |e| matches!(e, Effect::ChangeZoneAll { .. }));
        act(&mut r, activate_action(walker, exile));
        assert!(r.act(GameAction::ChooseX { value: 8 }).is_err());
        act(&mut r, GameAction::ChooseX { value: x });
        settle(&mut r);
        let gone: Vec<ObjectId> = if x == 3 {
            vec![mine, theirs, speck, charter]
        } else {
            vec![speck]
        };
        for permanent in [mine, theirs, big, colorless, speck, charter] {
            let expected = if gone.contains(&permanent) {
                Zone::Exile
            } else {
                Zone::Battlefield
            };
            assert_eq!(zone(&r, permanent), expected, "X = {x}");
        }
        assert_eq!(counters(&r, walker, &CounterType::Loyalty), 7 - x);
        assert_quiet(&r);
    }
}

/// CR 606.4 + CR 121.1: -10 removes ten loyalty, gains 7, draws seven, then
/// puts up to seven permanent cards from your hand onto the battlefield.
#[test]
fn ugin_the_spirit_dragon_minus_ten_draws_and_deploys_up_to_seven() {
    for take in [0_usize, 2, 7] {
        let mut s = table();
        let walker = ugin(&mut s, 12);
        let held = ornithopter_in_hand(&mut s, P0);
        let ring = s
            .add_artifact_to_hand_from_oracle(P0, "Sol Ring", SOL_RING)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .id();
        let instant = spell(&mut s, P0, "Angel's Mercy", "{2}{W}{W}", true, ANGELS_MERCY);
        let eighth = s
            .add_creature_to_library_top(P0, "Synthetic Eighth", 2, 2)
            .id();
        let drawn: Vec<ObjectId> = (0..7)
            .map(|_| {
                s.add_creature_to_library_top(P0, "Synthetic Bear", 2, 2)
                    .id()
            })
            .collect();
        let mut r = s.build();
        let ultimate = ability(&r, walker, |e| matches!(e, Effect::GainLife { .. }));
        let life = r.life(P0);
        let mut events = act(&mut r, activate_action(walker, ultimate));
        assert_eq!(counters(&r, walker, &CounterType::Loyalty), 2);
        events.extend(settle(&mut r));
        assert_eq!(r.life(P0), life + 7);
        assert_eq!(sorted(drawn_by(&events, P0)), sorted(drawn.clone()));
        for &card in &drawn {
            assert_eq!(zone(&r, card), Zone::Hand);
        }
        assert_eq!(zone(&r, eighth), Zone::Library);
        let (choices, count) = zone_choices(&r);
        assert_eq!(count, 7);
        let mut permanents = vec![held, ring];
        permanents.extend(drawn.iter().copied());
        assert_eq!(choices, sorted(permanents.clone()));
        let eight = r.act(GameAction::SelectCards {
            cards: permanents[..8].to_vec(),
        });
        assert!(eight.is_err(), "{eight:?}");
        let cards = permanents[..take].to_vec();
        act(
            &mut r,
            GameAction::SelectCards {
                cards: cards.clone(),
            },
        );
        settle(&mut r);
        for &card in &permanents {
            let expected = if cards.contains(&card) {
                Zone::Battlefield
            } else {
                Zone::Hand
            };
            assert_eq!(zone(&r, card), expected, "take = {take}, card {card:?}");
        }
        assert_eq!(zone(&r, instant), Zone::Hand);
        assert_eq!(zone(&r, eighth), Zone::Library);
        assert_quiet(&r);
    }
}

// ---------------------------------------------------------------------------
// Tezzeret the Seeker
// ---------------------------------------------------------------------------

fn tezzeret(s: &mut GameScenario, loyalty: u32) -> ObjectId {
    s.add_planeswalker_from_oracle(
        P0,
        "Tezzeret the Seeker",
        "Tezzeret",
        loyalty,
        TEZZERET_THE_SEEKER,
    )
    .as_legendary()
    .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}{U}"))
    .id()
}

fn tap_all(r: &mut GameRunner, ids: &[ObjectId]) {
    for id in ids {
        r.state_mut().objects.get_mut(id).expect("permanent").tapped = true;
    }
}

/// CR 601.2c: +1 untaps up to two target artifacts, whoever controls them.
#[test]
fn tezzeret_the_seeker_plus_one_untaps_up_to_two_artifacts() {
    for wanted in [0_usize, 1, 2] {
        let mut s = table();
        let walker = tezzeret(&mut s, 4);
        let first = blank_artifact(&mut s, P0);
        let second = blank_artifact(&mut s, P1);
        let third = blank_artifact(&mut s, P0);
        let creature = s.add_vanilla(P0, 2, 2);
        let mut r = s.build();
        tap_all(&mut r, &[first, second, third, creature]);
        let untap = ability(&r, walker, |e| matches!(e, Effect::SetTapState { .. }));
        act(&mut r, activate_action(walker, untap));
        let slots = target_slots(&r);
        assert_eq!(slots.len(), 2, "no third target may be announced");
        assert!(slots[0].contains(&TargetRef::Object(second)));
        assert!(!slots[0].contains(&TargetRef::Object(creature)));
        let chosen = [second, first];
        for &target in chosen.iter().take(wanted) {
            choose(&mut r, object(target));
        }
        while matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            choose(&mut r, None);
        }
        settle(&mut r);
        for (slot, &target) in chosen.iter().enumerate() {
            assert_eq!(r.state().objects[&target].tapped, slot >= wanted);
        }
        assert!(r.state().objects[&third].tapped);
        assert_eq!(counters(&r, walker, &CounterType::Loyalty), 5);
        assert_quiet(&r);
    }
}

/// CR 107.3a + CR 701.23b: X is announced before the search.
#[test]
fn tezzeret_the_seeker_minus_x_searches_for_a_small_enough_artifact() {
    for find in [true, false] {
        let mut s = table();
        let walker = tezzeret(&mut s, 4);
        let fits = s
            .add_creature_to_library_top(P0, "Synthetic Fit", 0, 0)
            .as_artifact()
            .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
            .id();
        let cheaper = s
            .add_creature_to_library_top(P0, "Synthetic Cheap", 0, 0)
            .as_artifact()
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
            .id();
        s.add_creature_to_library_top(P0, "Synthetic Large", 0, 0)
            .as_artifact()
            .with_mana_cost(parse_mtgjson_mana_cost("{3}"));
        s.add_creature_to_library_top(P0, "Synthetic Bear", 2, 2)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}"));
        let mut r = s.build();
        let search = ability(&r, walker, |e| matches!(e, Effect::SearchLibrary { .. }));
        act(&mut r, activate_action(walker, search));
        assert!(r.act(GameAction::ChooseX { value: 5 }).is_err());
        let mut events = act(&mut r, GameAction::ChooseX { value: 2 });
        events.extend(settle(&mut r));
        assert_eq!(search_choices(&r), sorted(vec![fits, cheaper]));
        let both = r.act(GameAction::SelectCards {
            cards: vec![fits, cheaper],
        });
        assert!(both.is_err(), "{both:?}");
        let cards = if find { vec![fits] } else { vec![] };
        events.extend(act(&mut r, GameAction::SelectCards { cards }));
        events.extend(settle(&mut r));
        let expected = if find {
            Zone::Battlefield
        } else {
            Zone::Library
        };
        assert_eq!(zone(&r, fits), expected);
        assert_eq!(zone(&r, cheaper), Zone::Library);
        assert_eq!(shuffles(&events, P0), 1);
        assert_eq!(counters(&r, walker, &CounterType::Loyalty), 2);
        assert_quiet(&r);
    }
}

/// CR 611.2a + CR 613.4b: -5 sets the base power and toughness of your
/// artifacts until end of turn.
#[test]
fn tezzeret_the_seeker_minus_five_animates_your_artifacts_for_the_turn() {
    let mut s = table();
    stock(&mut s, P0);
    stock(&mut s, P1);
    let walker = tezzeret(&mut s, 6);
    let relic = blank_artifact(&mut s, P0);
    let golem = s
        .add_creature(P0, "Synthetic Golem", 1, 1)
        .as_artifact_creature()
        .with_plus_counters(1)
        .id();
    let theirs = blank_artifact(&mut s, P1);
    let bear = s.add_vanilla(P0, 2, 2);
    let seat = s
        .add_land_from_oracle(P0, "Seat of the Synod", SEAT_OF_THE_SYNOD)
        .as_artifact_land()
        .id();
    let mut r = s.build();
    let animate = ability(&r, walker, |e| matches!(e, Effect::GenericEffect { .. }));
    act(&mut r, activate_action(walker, animate));
    settle(&mut r);
    let is_creature = |r: &GameRunner, id: ObjectId| has_core_type(r, id, CoreType::Creature);
    assert!(is_creature(&r, relic));
    assert!(has_core_type(&r, relic, CoreType::Artifact));
    for kept in [CoreType::Land, CoreType::Artifact, CoreType::Creature] {
        assert!(has_core_type(&r, seat, kept), "{kept:?}");
    }
    assert_eq!(pt(&r, seat), (Some(5), Some(5)));
    assert_eq!(pt(&r, relic), (Some(5), Some(5)));
    assert_eq!(pt(&r, golem), (Some(6), Some(6)));
    assert!(!is_creature(&r, theirs));
    assert_eq!(pt(&r, bear), (Some(2), Some(2)));
    assert_eq!(counters(&r, walker, &CounterType::Loyalty), 1);

    drive_until(&mut r, |r| r.state().phase == Phase::End);
    assert_eq!(r.state().active_player, P0);
    assert!(is_creature(&r, seat));
    assert_eq!(pt(&r, seat), (Some(5), Some(5)));

    drive_until(&mut r, |r| r.state().active_player == P1);
    assert!(!is_creature(&r, relic));
    assert!(!is_creature(&r, seat));
    assert!(has_core_type(&r, seat, CoreType::Land));
    assert_eq!(pt(&r, golem), (Some(2), Some(2)));
}
