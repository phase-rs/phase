//! CR 109.2c + CR 113.7: "target activated or triggered ability ... from a[n]
//! <description> source" restricts the target to abilities whose source, in any
//! zone, matches the description. The restriction is read at announcement
//! (CR 601.2c) and again at resolution (CR 608.2b), and a source that left is
//! read as it last existed (CR 113.7a). Every row drives casts and activations
//! through `GameRunner` with the cards' printed Oracle text.

use std::collections::BTreeSet;

use engine::game::casting::activated_ability_definitions;
use engine::game::commander::{controls_any_commander, controls_own_commander};
use engine::game::coverage::build_parse_details_for_face;
use engine::game::dungeon::DungeonId;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::quantity::resolve_quantity;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::game::targeting::find_legal_targets;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityTag, Effect, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, PersistedGameState, PersistedRestoreFinalization, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const TAWNOS: &str = "Haste\n{U}{R}, {T}: Copy target activated or triggered ability you control from an artifact source. You may choose new targets for the copy. (Mana abilities can't be targeted.)";
const ECHO: &str = "Vigilance\n{1}, {T}: Copy target activated or triggered ability you control from a creature source. You may choose new targets for the copy. (Mana abilities can't be targeted.)";
const SCIENTIST_SUPREME: &str = "Pay 2 life: Copy target activated or triggered ability you control from an artifact source. You may choose new targets for the copy. Activate only during your turn and only once each turn. (Mana abilities can't be targeted.)";
const WEAVER_OF_HARMONY: &str = "Other enchantment creatures you control get +1/+1.\n{G}, {T}: Copy target activated or triggered ability you control from an enchantment source. You may choose new targets for the copy. (Mana abilities can't be targeted.)";
const PEREGRINE_DYNAMO: &str = "Haste\n{1}, {T}: Copy target activated or triggered ability you control from another legendary source that's not a commander. You may choose new targets for the copy. (Mana abilities can't be targeted.)";
const ABSTRUSE_ARCHAIC: &str = "Vigilance\n{1}, {T}: Copy target activated or triggered ability you control from a colorless source. You may choose new targets for the copy. (Mana abilities can't be targeted.)";
const RUST: &str =
    "Counter target activated ability from an artifact source. (Mana abilities can't be targeted.)";
const GREEN_SLIME: &str = "Flash\nWhen this creature enters, counter target activated or triggered ability from an artifact or enchantment source. If a permanent's ability is countered this way, destroy that permanent.\nForetell {G} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";
const ROD_OF_RUIN: &str = "{3}, {T}: This artifact deals 1 damage to any target.";
const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const PYRITE_SPELLBOMB: &str = "{R}, Sacrifice this artifact: It deals 2 damage to any target.\n{1}, Sacrifice this artifact: Draw a card.";
const BOTTLE_GNOMES: &str = "Sacrifice this creature: You gain 3 life.";
const MOGG_FANATIC: &str = "Sacrifice this creature: It deals 1 damage to any target.";
const NEUROK_TRANSMUTER: &str = "{U}: Target creature becomes an artifact in addition to its other types until end of turn.\n{U}: Until end of turn, target artifact creature becomes blue and isn't an artifact.";
const HOLLOW_ONE: &str = "This spell costs {2} less to cast for each card you've cycled or discarded this turn.\nCycling {2} ({2}, Discard this card: Draw a card.)";
const BARKHIDE_MAULER: &str = "Cycling {2} ({2}, Discard this card: Draw a card.)";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const REVEKA: &str =
    "{T}: Reveka deals 2 damage to any target and doesn't untap during your next untap step.";
const DOOM_BLADE: &str = "Destroy target nonblack creature.";
const MIRROR_GALLERY: &str = "The \"legend rule\" doesn't apply.";
const BURST_OF_ENERGY: &str = "Untap target permanent.";
const STEEL_OVERSEER: &str = "{T}: Put a +1/+1 counter on each artifact creature you control.";
const REALITY_RIPPLE: &str = "Target artifact, creature, or land phases out. (While it's phased out, it's treated as though it doesn't exist. It phases in before its controller untaps during their next untap step.)";
const OMEN_OF_THE_SEA: &str = "Flash (You may cast this spell any time you could cast an instant.)\nWhen this enchantment enters, scry 2, then draw a card.\n{2}{U}, Sacrifice this enchantment: Scry 2. (Look at the top two cards of your library, then put any number of them on the bottom and the rest on top in any order.)";
const ELVISH_VISIONARY: &str = "When this creature enters, draw a card.";
const SOLEMN_SIMULACRUM: &str = "When this creature enters, you may search your library for a basic land card, put that card onto the battlefield tapped, then shuffle.\nWhen this creature dies, you may draw a card.";
const MISTMEADOW_WITCH: &str = "{2}{W}{U}: Exile target creature. Return that card to the battlefield under its owner's control at the beginning of the next end step.";
const PLANAR_INCISION: &str = "Exile target artifact or creature, then return it to the battlefield under its owner's control with a +1/+1 counter on it.";
const COGWORK_ASSEMBLER: &str = "{7}: Create a token that's a copy of target artifact. That token gains haste. Exile it at the beginning of the next end step.";
const MISHRAS_BAUBLE: &str = "{T}, Sacrifice this artifact: Look at the top card of target player's library. Draw a card at the beginning of the next turn's upkeep.";
const COPY_ARTIFACT: &str = "You may have this enchantment enter as a copy of any artifact on the battlefield, except it's an enchantment in addition to its other types.";
const AETHERLING: &str = "{U}: Exile this creature. Return it to the battlefield under its owner's control at the beginning of the next end step.\n{U}: This creature can't be blocked this turn.\n{1}: This creature gets +1/-1 until end of turn.\n{1}: This creature gets -1/+1 until end of turn.";
const NORIN: &str = "When a player casts a spell or a creature attacks, exile Norin. Return it to the battlefield under its owner's control at the beginning of the next end step.";
const MURDER: &str = "Destroy target creature.";
const FLAMEHOLD_GRAPPLER: &str = "First strike\nWhen this creature enters, copy the next spell you cast this turn when you cast it. You may choose new targets for the copy. (A copy of a permanent spell becomes a token.)";
const LOKI_LAUFEYSON: &str = "{1}, {T}: When you next cast an instant or sorcery spell with mana value less than or equal to Loki's power this turn, copy that spell. You may choose new targets for the copy.\nPower-up — {4}{R}: Put two +1/+1 counters on Loki. (Activate each power-up ability only once. Reduce the cost by his mana cost if he entered this turn.)";
const TURN_AGAINST: &str = "Devoid (This card has no color.)\nGain control of target creature until end of turn. Untap that creature. It gains haste until end of turn.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const INALLA: &str = "Eminence — Whenever another nontoken Wizard you control enters, if Inalla is in the command zone or on the battlefield, you may pay {1}. If you do, create a token that's a copy of that Wizard. The token gains haste. Exile it at the beginning of the next end step.\nTap five untapped Wizards you control: Target player loses 7 life.";
const BIOTRANSFERENCE: &str = "Creatures you control are artifacts in addition to their other types. The same is true for creature spells you control and creature cards you own that aren't on the battlefield.\nWhenever you cast an artifact spell, you lose 1 life and create a 2/2 black Necron Warrior artifact creature token.";
const SAURON: &str = "When you cast this spell, amass Orcs 5, mill five cards, then return a creature card from your graveyard to the battlefield.\nTrample\nWhenever a commander an opponent controls dies, the Ring tempts you.";
const VETERAN_DUNGEONEER: &str = "When this creature enters, venture into the dungeon. (Enter the first room or advance to the next room.)";
const VEDALKEN_ORRERY: &str = "You may cast spells as though they had flash.";
const PRIDE_OF_THE_CLOUDS: &str = "Flying\nThis creature gets +1/+1 for each other creature on the battlefield with flying.\nForecast — {2}{W}{U}, Reveal this creature from your hand: Create a 1/1 white and blue Bird creature token with flying. (Activate only during your upkeep and only once each turn.)";
const FUNERAL_CHARM: &str = "Choose one —\n• Target player discards a card.\n• Target creature gets +2/-1 until end of turn.\n• Target creature gains swampwalk until end of turn. (It can't be blocked as long as defending player controls a Swamp.)";
const SCRAPWORK_MUTT: &str = "When this creature enters, you may discard a card. If you do, draw a card.\nUnearth {1}{R} ({1}{R}: Return this card from your graveyard to the battlefield. It gains haste. Exile it at the beginning of the next end step or if it would leave the battlefield. Unearth only as a sorcery.)";
const BROKKOS: &str = "Mutate {2}{U/B}{G}{G} (If you cast this spell for its mutate cost, put it over or under target non-Human creature you own. They mutate into the creature on top plus all abilities from under it.)\nTrample\nYou may cast this card from your graveyard using its mutate ability.";
const DREGSCAPE_ZOMBIE: &str = "Unearth {B} ({B}: Return this card from your graveyard to the battlefield. It gains haste. Exile it at the beginning of the next end step or if it would leave the battlefield. Unearth only as a sorcery.)";
const ENCHANTED_EVENING: &str = "All permanents are enchantments in addition to their other types.";
const LEYLINE_OF_THE_GUILDPACT: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nEach nonland permanent you control is all colors.\nLands you control are every basic land type in addition to their other types.";
const CALIM: &str = "Flying, Ward {2}\nCalim's Breath — {1}{U}, Discard this card: Tap up to one target nonland permanent. Draw a card. Then you may exile two other cards named Calim, Djinn Emperor from your graveyard. When you do, return this card from your graveyard to the battlefield tapped.\nWhen you discard this card, conjure a card named Calim, Djinn Emperor into your library seventh from the top.";
const OBZEDAT: &str = "When Obzedat enters, target opponent loses 2 life and you gain 2 life.\nAt the beginning of your end step, you may exile Obzedat. If you do, return it to the battlefield under its owner's control at the beginning of your next upkeep. It gains haste.";
const ABUELO: &str = "Flying, ward {2}\n{1}{W}{U}: Exile another target creature or artifact you control. Return it to the battlefield under its owner's control at the beginning of the next end step.";
const TIDEBINDER: &str = "Flash\nWhen this creature enters, counter up to one target activated or triggered ability. If an ability of an artifact, creature, or planeswalker is countered this way, that permanent loses all abilities for as long as this creature remains on the battlefield. (Mana abilities can't be targeted.)";

// ---- Boards ---------------------------------------------------------------

fn board(phase: Phase) -> GameScenario {
    stocked(GameScenario::new(), phase)
}

fn commander_board(phase: Phase) -> GameScenario {
    let s = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    stocked(s, phase)
}

fn stocked(mut s: GameScenario, phase: Phase) -> GameScenario {
    s.at_phase(phase);
    for player in [P0, P1] {
        s.with_library_top(player, &["Forest"; 6]);
    }
    s
}

fn tawnos(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(player, "Tawnos, Urza's Apprentice", 1, 3, TAWNOS)
        .as_legendary()
        .with_color(vec![ManaColor::Blue, ManaColor::Red])
        .id()
}

fn echo(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Echo, Perceptive Prodigy", 1, 4, ECHO)
        .as_legendary()
        .with_color(vec![ManaColor::Blue])
        .id()
}

fn weaver(s: &mut GameScenario) -> ObjectId {
    s.add_enchantment_from_oracle(P0, "Weaver of Harmony", WEAVER_OF_HARMONY)
        .as_creature()
        .with_color(vec![ManaColor::Green])
        .id()
}

fn rod(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_artifact_from_oracle(player, "Rod of Ruin", ROD_OF_RUIN)
        .id()
}

fn pyromancer(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(player, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
        .with_color(vec![ManaColor::Red])
        .id()
}

fn transmuter(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Neurok Transmuter", 2, 2, NEUROK_TRANSMUTER)
        .with_color(vec![ManaColor::Blue])
        .id()
}

fn bonesplitter(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_artifact_from_oracle(player, "Bonesplitter", BONESPLITTER)
        .with_subtypes(vec!["Equipment"])
        .id()
}

fn dynamo(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "The Peregrine Dynamo", 1, 5, PEREGRINE_DYNAMO)
        .as_artifact_creature()
        .as_legendary()
        .id()
}

fn reveka(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Reveka, Wizard Savant", 0, 1, REVEKA)
        .as_legendary()
        .with_subtypes(vec!["Dwarf", "Wizard"])
        .with_color(vec![ManaColor::Blue])
        .id()
}

fn brokkos_in_hand(s: &mut GameScenario, commander: bool) -> ObjectId {
    let mut card =
        s.add_creature_to_hand_from_oracle(P0, "Brokkos, Apex of Forever", 6, 6, BROKKOS);
    card.as_legendary()
        .with_subtypes(vec!["Nightmare", "Beast", "Elemental"])
        .with_color(vec![ManaColor::Black, ManaColor::Green, ManaColor::Blue]);
    if commander {
        card.commander();
    }
    card.id()
}

/// A free instant in hand: the rows are about targets, not mana.
fn instant(s: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn omen_in_hand(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_enchantment_to_hand_from_oracle(player, "Omen of the Sea", OMEN_OF_THE_SEA)
        .from_oracle_text_with_keywords(&["Flash", "Scry"], OMEN_OF_THE_SEA)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn green_slime_in_hand(s: &mut GameScenario) -> ObjectId {
    free(s.add_creature_to_hand_from_oracle(P0, "Green Slime", 2, 2, GREEN_SLIME))
}

fn free(mut card: CardBuilder<'_>) -> ObjectId {
    card.with_mana_cost(ManaCost::zero()).id()
}

fn start(s: GameScenario, active: PlayerId) -> GameRunner {
    let mut runner = s.build();
    let state = runner.state_mut();
    state.active_player = active;
    state.priority_player = active;
    state.waiting_for = WaitingFor::Priority { player: active };
    runner
}

// ---- Driving --------------------------------------------------------------

/// Tops up every color, since the pool empties between steps.
fn fund(runner: &mut GameRunner) {
    let types = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ];
    for player in &mut runner.state_mut().players {
        for ty in types {
            for _ in 0..4 {
                player
                    .mana_pool
                    .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
            }
        }
    }
}

fn pass(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("pass priority");
}

fn object(id: ObjectId) -> TargetRef {
    TargetRef::Object(id)
}

fn set(ids: &[ObjectId]) -> BTreeSet<ObjectId> {
    ids.iter().copied().collect()
}

fn on_stack(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| entry.id == id)
}

fn top(runner: &GameRunner) -> ObjectId {
    runner.state().stack.back().expect("stack entry").id
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn has_type(runner: &GameRunner, id: ObjectId, ty: CoreType) -> bool {
    runner.state().objects[&id]
        .card_types
        .core_types
        .contains(&ty)
}

/// The `nth` printed activated ability of `source`.
fn activation(runner: &GameRunner, source: ObjectId, nth: usize) -> GameAction {
    let ability_index = activated_ability_definitions(runner.state(), source)
        .get(nth)
        .unwrap_or_else(|| panic!("{source:?} has no activated ability {nth}"))
        .0;
    GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn casting(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

/// Announces `action`, answers one prompt per target, and returns the new
/// stack entry. A sole legal target is selected by the engine without asking.
fn announce(runner: &mut GameRunner, action: GameAction, targets: &[TargetRef]) -> ObjectId {
    fund(runner);
    let before = runner.state().stack.len();
    runner.act(action).expect("announce");
    for target in targets {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(target.clone()),
                })
                .expect("choose target");
        }
    }
    assert_eq!(
        runner.state().stack.len(),
        before + 1,
        "not put on the stack: {:?}",
        runner.state().waiting_for
    );
    let entry = runner.state().stack.back().unwrap();
    assert_eq!(entry.ability().map_or(&[][..], |a| &a.targets), targets);
    entry.id
}

fn activate(
    runner: &mut GameRunner,
    source: ObjectId,
    nth: usize,
    targets: &[TargetRef],
) -> ObjectId {
    let action = activation(runner, source, nth);
    announce(runner, action, targets)
}

fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[TargetRef]) -> ObjectId {
    let action = casting(runner, spell);
    announce(runner, action, targets)
}

/// Casts `spell` for its mutate cost and merges it with `onto`.
fn mutate(runner: &mut GameRunner, spell: ObjectId, onto: ObjectId, side: MergeSide) {
    fund(runner);
    runner
        .cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(onto)
        .resolve();
    runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .expect("mutate");
    assert_eq!(runner.state().objects[&onto].merged_components.len(), 2);
}

fn cycle(runner: &mut GameRunner, card: ObjectId) -> ObjectId {
    let ability_index = runner.state().objects[&card]
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Cycling))
        .expect("cycling ability");
    let id = announce(
        runner,
        GameAction::ActivateAbility {
            source_id: card,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
        &[],
    );
    assert_eq!(zone(runner, card), Zone::Graveyard, "reach: discarded");
    id
}

fn equip(runner: &mut GameRunner, equipment: ObjectId, creature: ObjectId) -> ObjectId {
    fund(runner);
    let before = runner.state().stack.len();
    let action = GameAction::Equip {
        equipment_id: equipment,
        target_id: creature,
    };
    runner.act(action.clone()).expect("announce equip");
    if matches!(runner.state().waiting_for, WaitingFor::EquipTarget { .. }) {
        runner.act(action).expect("choose equip target");
    }
    assert_eq!(runner.state().stack.len(), before + 1);
    top(runner)
}

fn prompt_targets(runner: &GameRunner) -> Option<BTreeSet<ObjectId>> {
    let slots = match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. }
        | WaitingFor::TriggerTargetSelection { target_slots, .. } => target_slots,
        _ => return None,
    };
    let [slot] = slots.as_slice() else {
        panic!("expected one target slot, got {slots:?}");
    };
    Some(slot.legal_targets.iter().map(object_id).collect())
}

fn object_id(target: &TargetRef) -> ObjectId {
    match target {
        TargetRef::Object(id) => *id,
        TargetRef::Player(player) => panic!("a stack-ability filter offered {player:?}"),
    }
}

/// CR 601.2c: the targets a real announcement of `action` offers, on a copy of
/// the game. Empty when there is no legal target to announce it with.
fn offers_of(runner: &GameRunner, action: GameAction) -> BTreeSet<ObjectId> {
    let mut trial = GameRunner::from_state(runner.state().clone());
    fund(&mut trial);
    let before = trial.state().stack.len();
    if trial.act(action).is_err() {
        return BTreeSet::new();
    }
    prompt_targets(&trial).unwrap_or_else(|| {
        assert_eq!(
            trial.state().stack.len(),
            before + 1,
            "{:?}",
            trial.state().waiting_for
        );
        let ability = trial.state().stack.back().unwrap().ability();
        ability.unwrap().targets.iter().map(object_id).collect()
    })
}

/// What `copier`'s only activated ability may target now.
fn offers(runner: &GameRunner, copier: ObjectId) -> BTreeSet<ObjectId> {
    offers_of(runner, activation(runner, copier, 0))
}

/// Passes priority once, or answers the prompt a resolving ability raised.
fn step(runner: &mut GameRunner) {
    let action = match &runner.state().waiting_for {
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
        WaitingFor::ScryChoice { cards, .. } => GameAction::SelectCards {
            cards: cards.clone(),
        },
        WaitingFor::OptionalEffectChoice { .. } | WaitingFor::CommanderZoneChoice { .. } => {
            GameAction::DecideOptionalEffect { accept: true }
        }
        other => panic!("unexpected prompt {other:?}"),
    };
    runner.act(action).expect("step");
}

/// Steps until `id` has left the stack and a player has priority again.
fn resolve(runner: &mut GameRunner, id: ObjectId) {
    for _ in 0..24 {
        let settled = matches!(runner.state().waiting_for, WaitingFor::Priority { .. });
        if !on_stack(runner, id) && settled {
            return;
        }
        step(runner);
    }
    panic!("{id:?} did not resolve");
}

fn resolve_all(runner: &mut GameRunner) {
    while let Some(entry) = runner.state().stack.back() {
        let id = entry.id;
        resolve(runner, id);
    }
}

/// Resolves a permanent spell and returns the enters trigger it put on the stack.
fn enters_trigger(runner: &mut GameRunner, card: ObjectId) -> ObjectId {
    enters_trigger_from(runner, card, card)
}

/// As [`enters_trigger`], for a trigger of `source`.
fn enters_trigger_from(runner: &mut GameRunner, card: ObjectId, source: ObjectId) -> ObjectId {
    let spell = cast(runner, card, &[]);
    resolve(runner, spell);
    assert_eq!(zone(runner, card), Zone::Battlefield, "reach: entered");
    let trigger = runner.state().stack.back().expect("enters trigger");
    assert_eq!(trigger.source_id, source);
    trigger.id
}

/// Casts Green Slime and stops at its trigger's target prompt.
fn slime_prompt(runner: &mut GameRunner, slime: ObjectId) {
    cast(runner, slime, &[]);
    for _ in 0..4 {
        if zone(runner, slime) == Zone::Battlefield {
            break;
        }
        pass(runner);
    }
    assert_eq!(zone(runner, slime), Zone::Battlefield, "reach: entered");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

fn choose(runner: &mut GameRunner, target: ObjectId) -> ObjectId {
    runner
        .act(GameAction::ChooseTarget {
            target: Some(object(target)),
        })
        .expect("choose target");
    top(runner)
}

// ---- V1: the announce gate ------------------------------------------------

#[test]
fn a_copier_is_offered_only_abilities_of_the_printed_source() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let echo = echo(&mut s);
    let rod = rod(&mut s, P0);
    let pyromancer = pyromancer(&mut s, P0);
    let mut r = start(s, P0);

    let ping = activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P1)]);
    assert_eq!(offers(&r, tawnos), set(&[zap]));
    assert_eq!(offers(&r, echo), set(&[ping]));

    // CR 707.10: Rod of Ruin's ability and its copy each deal 1; so does the
    // Pyromancer's.
    let life = r.life(P1);
    let copying = activate(&mut r, tawnos, 0, &[object(zap)]);
    resolve(&mut r, copying);
    assert_eq!(r.state().stack.len(), 3, "the copy joined both originals");
    resolve_all(&mut r);
    assert_eq!(r.life(P1), life - 3);
}

// ---- V2: a source that left -----------------------------------------------

#[test]
fn a_sacrificed_artifact_is_still_an_artifact_source() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let echo = echo(&mut s);
    let pyromancer = pyromancer(&mut s, P0);
    let bomb = s
        .add_artifact_from_oracle(P0, "Pyrite Spellbomb", PYRITE_SPELLBOMB)
        .id();
    let mut r = start(s, P0);

    let ping = activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    let draw = activate(&mut r, bomb, 1, &[]);
    assert_eq!(zone(&r, bomb), Zone::Graveyard);
    assert_eq!(offers(&r, tawnos), set(&[draw]));
    assert_eq!(offers(&r, echo), set(&[ping]));

    let hand = r.state().players[0].hand.len();
    activate(&mut r, tawnos, 0, &[object(draw)]);
    resolve_all(&mut r);
    assert_eq!(r.state().players[0].hand.len(), hand + 2);
}

/// CR 113.7a + CR 400.7: the source is read as it last existed on the
/// battlefield, not as the card it became in the graveyard.
#[test]
fn a_sacrificed_source_is_not_judged_as_the_graveyard_card() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let echo = echo(&mut s);
    let transmuter = transmuter(&mut s);
    let rod = rod(&mut s, P0);
    let gnomes = s
        .add_creature_from_oracle(P0, "Bottle Gnomes", 1, 3, BOTTLE_GNOMES)
        .as_artifact_creature()
        .id();
    let fanatic = s
        .add_creature_from_oracle(P0, "Mogg Fanatic", 1, 1, MOGG_FANATIC)
        .with_color(vec![ManaColor::Red])
        .id();
    let mut r = start(s, P0);

    let gain_type = activate(&mut r, transmuter, 0, &[object(fanatic)]);
    resolve(&mut r, gain_type);
    let lose_type = activate(&mut r, transmuter, 1, &[object(gnomes)]);
    resolve(&mut r, lose_type);
    assert!(has_type(&r, fanatic, CoreType::Artifact));
    assert!(!has_type(&r, gnomes, CoreType::Artifact));

    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P1)]);
    let gain_life = activate(&mut r, gnomes, 0, &[]);
    let throw = activate(&mut r, fanatic, 0, &[TargetRef::Player(P1)]);
    assert!(!has_type(&r, fanatic, CoreType::Artifact));
    assert!(has_type(&r, gnomes, CoreType::Artifact));

    assert_eq!(offers(&r, tawnos), set(&[zap, throw]));
    assert_eq!(offers(&r, echo), set(&[gain_life, throw]));
}

// ---- V3: a source that never was a permanent ------------------------------

#[test]
fn a_cycled_card_is_a_source_of_its_printed_types() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let echo = echo(&mut s);
    let hollow = s
        .add_creature_to_hand_from_oracle(P0, "Hollow One", 4, 4, HOLLOW_ONE)
        .as_artifact_creature()
        .id();
    let mauler = s
        .add_creature_to_hand_from_oracle(P0, "Barkhide Mauler", 4, 4, BARKHIDE_MAULER)
        .with_color(vec![ManaColor::Green])
        .id();
    let mut r = start(s, P0);

    let hollow_cycle = cycle(&mut r, hollow);
    let mauler_cycle = cycle(&mut r, mauler);
    assert_eq!(offers(&r, tawnos), set(&[hollow_cycle]));
    assert_eq!(offers(&r, echo), set(&[hollow_cycle, mauler_cycle]));
}

// ---- V4: keyword actions and their copies ---------------------------------

#[test]
fn an_equip_and_its_copy_are_abilities_of_the_equipment() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let bonesplitter = bonesplitter(&mut s, P0);
    let pyromancer = pyromancer(&mut s, P0);
    let rust = instant(&mut s, P0, "Rust", RUST);
    let mut r = start(s, P0);

    let original = equip(&mut r, bonesplitter, pyromancer);
    let ping = activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    assert_eq!(offers(&r, tawnos), set(&[original]));
    let copying = activate(&mut r, tawnos, 0, &[object(original)]);
    resolve(&mut r, copying);
    let copy = top(&r);
    assert!(![original, ping].contains(&copy), "reach: copied");
    // CR 707.10b: the copy has the original's source.
    assert_eq!(r.state().stack.back().unwrap().source_id, bonesplitter);

    let rust_action = casting(&r, rust);
    assert_eq!(offers_of(&r, rust_action), set(&[original, copy]));
    let countering = cast(&mut r, rust, &[object(copy)]);
    resolve(&mut r, countering);
    assert!(!on_stack(&r, copy));
    assert!(on_stack(&r, original) && on_stack(&r, ping));
}

// ---- V5: "another legendary source that's not a commander" ----------------

#[test]
fn peregrine_dynamo_excludes_itself_and_commanders() {
    let mut s = board(Phase::PreCombatMain);
    s.add_artifact_from_oracle(P0, "Mirror Gallery", MIRROR_GALLERY);
    let first = dynamo(&mut s);
    let second = dynamo(&mut s);
    let ordinary = reveka(&mut s);
    let commander = reveka(&mut s);
    let blades = [(); 2].map(|()| instant(&mut s, P0, "Doom Blade", DOOM_BLADE));
    let burst = instant(&mut s, P0, "Burst of Energy", BURST_OF_ENERGY);
    let pyromancer = pyromancer(&mut s, P0);
    let mut r = start(s, P0);
    // CR 903.3: the designation is an attribute of the card.
    r.state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;

    activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    let by_commander = activate(&mut r, commander, 0, &[TargetRef::Player(P1)]);
    let by_ordinary = activate(&mut r, ordinary, 0, &[TargetRef::Player(P1)]);
    assert_eq!(offers(&r, first), set(&[by_ordinary]));

    for (blade, creature) in blades.into_iter().zip([commander, ordinary]) {
        let destroy = cast(&mut r, blade, &[object(creature)]);
        resolve(&mut r, destroy);
        assert_eq!(zone(&r, creature), Zone::Graveyard);
    }
    assert!(on_stack(&r, by_commander));
    assert_eq!(offers(&r, first), set(&[by_ordinary]));

    // "Another" is relative to the copying permanent: the first Dynamo's own
    // pending ability is another legendary source's only to the second.
    let copying = activate(&mut r, first, 0, &[object(by_ordinary)]);
    let untap = cast(&mut r, burst, &[object(first)]);
    resolve(&mut r, untap);
    assert!(!r.state().objects[&first].tapped && on_stack(&r, copying));
    assert_eq!(offers(&r, first), set(&[by_ordinary]));
    assert_eq!(offers(&r, second), set(&[by_ordinary, copying]));
}

// ---- V6: the CR 608.2b recheck --------------------------------------------

#[test]
fn a_source_that_stops_matching_makes_the_target_illegal() {
    for responds in [true, false] {
        let mut s = board(Phase::PreCombatMain);
        let transmuter = transmuter(&mut s);
        let overseer = s
            .add_creature_from_oracle(P0, "Steel Overseer", 1, 1, STEEL_OVERSEER)
            .as_artifact_creature()
            .id();
        let thopter = s
            .add_creature_from_oracle(P0, "Ornithopter", 0, 2, "Flying")
            .as_artifact_creature()
            .id();
        let rust = instant(&mut s, P0, "Rust", RUST);
        let mut r = start(s, P0);

        let pump = activate(&mut r, overseer, 0, &[]);
        let countering = cast(&mut r, rust, &[object(pump)]);
        if responds {
            let lose_type = activate(&mut r, transmuter, 1, &[object(overseer)]);
            resolve(&mut r, lose_type);
            assert!(!has_type(&r, overseer, CoreType::Artifact));
        }
        resolve(&mut r, countering);
        assert_eq!(on_stack(&r, pump), responds, "responds={responds}");
        resolve_all(&mut r);
        let counters = r.state().objects[&thopter]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0);
        assert_eq!(counters, u32::from(responds), "responds={responds}");
    }
}

/// `filter::matches_stack_entry_filter` reads the source as target enumeration
/// does. Every copier and counter here reaches it when it resolves, through
/// `targeting::resolved_targets`. No printed card counts abilities by a described
/// source (nearest: Geometric Weird), so Tawnos's filter is counted here to make
/// the answer observable.
#[test]
fn stack_abilities_are_counted_by_their_source() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let rod = rod(&mut s, P0);
    let pyromancer = pyromancer(&mut s, P0);
    let mut r = start(s, P0);
    let copyable = activated_ability_definitions(r.state(), tawnos)
        .into_iter()
        .find_map(|(_, definition)| match &*definition.effect {
            Effect::CopySpell { target, .. } => Some(target.clone()),
            _ => None,
        })
        .expect("Tawnos copies an ability");
    let count = QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount { filter: copyable },
    };

    activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    assert_eq!(resolve_quantity(r.state(), &count, P0, tawnos), 0);
    activate(&mut r, rod, 0, &[TargetRef::Player(P1)]);
    assert_eq!(resolve_quantity(r.state(), &count, P0, tawnos), 1);
}

// ---- V7: colorless, and an ability with no source -------------------------

/// CR 726.2: the monarch's draw trigger has no source, so it is not from a
/// colorless one.
#[test]
fn the_monarch_trigger_has_no_colorless_source() {
    let mut s = board(Phase::PostCombatMain);
    let archaic = s
        .add_creature_from_oracle(P0, "Abstruse Archaic", 3, 4, ABSTRUSE_ARCHAIC)
        .id();
    let rod = rod(&mut s, P0);
    let pyromancer = pyromancer(&mut s, P0);
    let mut r = start(s, P0);
    r.state_mut().monarch = Some(P0);
    r.advance_to_phase(Phase::End);
    assert_eq!(r.state().phase, Phase::End);
    let monarch = top(&r);

    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P1)]);
    activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    assert_eq!(offers(&r, archaic), set(&[zap]));

    // Reach: an unrestricted copier could target the monarch's trigger.
    let any_ability = TargetFilter::StackAbility {
        controller: None,
        tag: None,
        kind: None,
    };
    assert!(find_legal_targets(r.state(), &any_ability, P0, archaic).contains(&object(monarch)));
}

// ---- V8: a phased-out source ----------------------------------------------

/// CR 702.26d: phasing out doesn't change zones, so the source is still the
/// artifact it was.
#[test]
fn a_phased_out_source_keeps_its_characteristics() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let rod = rod(&mut s, P0);
    let pyromancer = pyromancer(&mut s, P0);
    let ripple = instant(&mut s, P0, "Reality Ripple", REALITY_RIPPLE);
    let mut r = start(s, P0);

    activate(&mut r, pyromancer, 0, &[TargetRef::Player(P1)]);
    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P1)]);
    let phase_out = cast(&mut r, ripple, &[object(rod)]);
    resolve(&mut r, phase_out);
    assert!(r.state().objects[&rod].is_phased_out());
    assert_eq!(offers(&r, tawnos), set(&[zap]));
}

// ---- V9 and V13: Green Slime ----------------------------------------------

#[test]
fn green_slime_counters_and_destroys_an_artifact_or_enchantment() {
    let mut s = board(Phase::PreCombatMain);
    let rod = rod(&mut s, P1);
    let pyromancer = pyromancer(&mut s, P1);
    let omen = omen_in_hand(&mut s, P1);
    let slime = green_slime_in_hand(&mut s);
    let mut r = start(s, P1);

    let scry = enters_trigger(&mut r, omen);
    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P0)]);
    let ping = activate(&mut r, pyromancer, 0, &[TargetRef::Player(P0)]);
    pass(&mut r);
    slime_prompt(&mut r, slime);
    assert_eq!(prompt_targets(&r), Some(set(&[scry, zap])));

    for (victim, permanent, other) in [(zap, rod, scry), (scry, omen, zap)] {
        let mut r = GameRunner::from_state(r.state().clone());
        let counter = choose(&mut r, victim);
        resolve(&mut r, counter);
        assert!(!on_stack(&r, victim));
        assert!(on_stack(&r, other) && on_stack(&r, ping));
        assert_eq!(zone(&r, permanent), Zone::Graveyard);
    }
}

/// CR 707.10b: the copy's source is the Equipment, not the copy.
#[test]
fn green_slime_destroys_the_equipment_of_a_countered_equip_copy() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P1);
    let bonesplitter = bonesplitter(&mut s, P1);
    let slime = green_slime_in_hand(&mut s);
    let mut r = start(s, P1);

    let original = equip(&mut r, bonesplitter, tawnos);
    let copying = activate(&mut r, tawnos, 0, &[object(original)]);
    resolve(&mut r, copying);
    let copy = top(&r);
    assert_ne!(copy, original);
    if r.state().priority_player == P1 {
        pass(&mut r);
    }
    slime_prompt(&mut r, slime);
    assert_eq!(prompt_targets(&r), Some(set(&[original, copy])));
    let counter = choose(&mut r, copy);
    resolve(&mut r, counter);
    assert!(!on_stack(&r, copy) && on_stack(&r, original));
    assert_eq!(zone(&r, bonesplitter), Zone::Graveyard);
}

/// CR 400.7: the returned permanent is not the one whose ability was countered.
#[test]
fn green_slime_spares_a_permanent_that_left_and_returned() {
    let mut s = board(Phase::PreCombatMain);
    let rod = rod(&mut s, P1);
    let bonesplitter = bonesplitter(&mut s, P1);
    let pyromancer = pyromancer(&mut s, P1);
    let incision = instant(&mut s, P0, "Planar Incision", PLANAR_INCISION);
    let slime = green_slime_in_hand(&mut s);
    let mut r = start(s, P1);
    let life = r.life(P0);

    // A second legal target, so that the trigger's target is a choice.
    let attach = equip(&mut r, bonesplitter, pyromancer);
    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P0)]);
    pass(&mut r);
    slime_prompt(&mut r, slime);
    let counter = choose(&mut r, zap);
    let before = r.state().objects[&rod].incarnation;
    if r.state().priority_player == P1 {
        pass(&mut r);
    }
    let blink = cast(&mut r, incision, &[object(rod)]);
    resolve(&mut r, blink);
    assert_ne!(r.state().objects[&rod].incarnation, before);
    assert_eq!(zone(&r, rod), Zone::Battlefield);
    assert!(on_stack(&r, zap) && on_stack(&r, counter));

    resolve(&mut r, counter);
    assert!(!on_stack(&r, zap) && on_stack(&r, attach));
    assert_eq!(zone(&r, rod), Zone::Battlefield);
    resolve_all(&mut r);
    assert_eq!(r.life(P0), life);
}

// ---- V11: the coverage text -----------------------------------------------

#[test]
fn coverage_names_the_source_restriction() {
    let parsed = parse_oracle_text(RUST, "Rust", &[], &["Instant".to_string()], &[]);
    let face = CardFace {
        abilities: parsed.abilities,
        ..CardFace::default()
    };
    let details = format!("{:?}", build_parse_details_for_face(&face));
    assert!(details.contains("from source"), "{details}");
}

// ---- V12: triggered abilities ---------------------------------------------

#[test]
fn a_trigger_is_copied_only_from_the_printed_source() {
    let mut s = board(Phase::PreCombatMain);
    let weaver = weaver(&mut s);
    let visionary =
        free(s.add_creature_to_hand_from_oracle(P0, "Elvish Visionary", 1, 1, ELVISH_VISIONARY));
    let omen = omen_in_hand(&mut s, P0);
    let mut r = start(s, P0);

    let creature_draw = enters_trigger(&mut r, visionary);
    let scry = enters_trigger(&mut r, omen);
    assert!(on_stack(&r, creature_draw));
    assert_eq!(offers(&r, weaver), set(&[scry]));

    // Omen's trigger, its copy and the Visionary's trigger draw one card each.
    let hand = r.state().players[0].hand.len();
    activate(&mut r, weaver, 0, &[object(scry)]);
    resolve_all(&mut r);
    assert_eq!(r.state().players[0].hand.len(), hand + 3);
}

#[test]
fn a_dies_trigger_is_from_the_creature_that_died() {
    let mut s = board(Phase::PreCombatMain);
    let weaver = weaver(&mut s);
    let scientist = s
        .add_creature_from_oracle(P0, "Scientist Supreme of A.I.M.", 2, 2, SCIENTIST_SUPREME)
        .as_legendary()
        .with_color(vec![ManaColor::Blue, ManaColor::Black])
        .id();
    let solemn = s
        .add_creature_from_oracle(P0, "Solemn Simulacrum", 2, 2, SOLEMN_SIMULACRUM)
        .as_artifact_creature()
        .id();
    let omen = omen_in_hand(&mut s, P0);
    let blade = instant(&mut s, P0, "Doom Blade", DOOM_BLADE);
    let mut r = start(s, P0);

    let scry = enters_trigger(&mut r, omen);
    let destroy = cast(&mut r, blade, &[object(solemn)]);
    resolve(&mut r, destroy);
    let dies = top(&r);
    assert_eq!(r.state().stack.back().unwrap().source_id, solemn);
    assert_eq!(offers(&r, scientist), set(&[dies]));
    assert_eq!(offers(&r, weaver), set(&[scry]));
}

/// CR 113.7a: a delayed trigger whose creator left in an earlier step is read
/// from the Witch as it last existed on the battlefield: also when it died before
/// its ability resolved, or became an artifact only after that.
#[test]
fn a_delayed_trigger_keeps_the_source_it_was_created_by() {
    for (artifact, changed_last, died_first) in [
        (true, false, false),
        (true, true, false),
        (false, false, false),
        (true, false, true),
        (false, false, true),
    ] {
        let mut s = board(Phase::PostCombatMain);
        let tawnos = tawnos(&mut s, P0);
        let echo = echo(&mut s);
        let transmuter = transmuter(&mut s);
        let rod = rod(&mut s, P0);
        let witch = s
            .add_creature_from_oracle(P0, "Mistmeadow Witch", 1, 1, MISTMEADOW_WITCH)
            .with_color(vec![ManaColor::White, ManaColor::Blue])
            .id();
        let thopter = s
            .add_creature_from_oracle(P0, "Ornithopter", 0, 2, "Flying")
            .as_artifact_creature()
            .id();
        let blade = instant(&mut s, P0, "Doom Blade", DOOM_BLADE);
        let mut r = start(s, P0);

        if artifact && !changed_last {
            let gain_type = activate(&mut r, transmuter, 0, &[object(witch)]);
            resolve(&mut r, gain_type);
        }
        let exile = activate(&mut r, witch, 0, &[object(thopter)]);
        if !died_first {
            resolve(&mut r, exile);
        }
        if changed_last {
            let gain_type = activate(&mut r, transmuter, 0, &[object(witch)]);
            resolve(&mut r, gain_type);
        }
        assert_eq!(has_type(&r, witch, CoreType::Artifact), artifact);
        let destroy = cast(&mut r, blade, &[object(witch)]);
        resolve(&mut r, destroy);
        assert_eq!(zone(&r, witch), Zone::Graveyard);
        assert_eq!(on_stack(&r, exile), died_first);
        resolve(&mut r, exile);
        assert_eq!(zone(&r, thopter), Zone::Exile);
        assert!(!has_type(&r, witch, CoreType::Artifact));

        r.advance_to_phase(Phase::End);
        assert_eq!(r.state().phase, Phase::End);
        let returning = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, witch);
        let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P1)]);
        let expected = if artifact {
            set(&[returning, zap])
        } else {
            set(&[zap])
        };
        assert_eq!(
            offers(&r, tawnos),
            expected,
            "artifact={artifact} changed_last={changed_last} died_first={died_first}"
        );
        assert_eq!(offers(&r, echo), set(&[returning]));
    }
}

/// CR 113.7a + CR 603.7e: a token sacrificed for the cost no longer exists when
/// its ability resolves, and is still the source of the trigger that creates.
#[test]
fn a_delayed_trigger_of_a_token_that_ceased_to_exist_has_its_source() {
    let mut s = board(Phase::PostCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let assembler = s
        .add_creature_from_oracle(P0, "Cogwork Assembler", 2, 3, COGWORK_ASSEMBLER)
        .as_artifact_creature()
        .id();
    let bauble = s
        .add_artifact_from_oracle(P0, "Mishra's Bauble", MISHRAS_BAUBLE)
        .id();
    let mut r = start(s, P0);

    let copying = activate(&mut r, assembler, 0, &[object(bauble)]);
    resolve(&mut r, copying);
    let token = r
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| r.state().objects[id].is_token)
        .expect("Cogwork Assembler's token");
    let look = activate(&mut r, token, 0, &[TargetRef::Player(P1)]);
    assert!(!r.state().objects.contains_key(&token), "reach: it is gone");
    resolve(&mut r, look);

    r.advance_to_phase(Phase::Upkeep);
    assert_eq!(r.state().active_player, P1, "reach: the next turn");
    let draw = top(&r);
    assert_eq!(r.state().stack.back().unwrap().source_id, token);
    if r.state().priority_player == P1 {
        pass(&mut r);
    }
    let hand = r.state().players[0].hand.len();
    let copying = activate(&mut r, tawnos, 0, &[object(draw)]);
    resolve(&mut r, copying);
    resolve_all(&mut r);
    assert_eq!(r.state().players[0].hand.len(), hand + 2);
}

/// CR 113.7a + CR 603.7e: Copy Artifact, sacrificed as a copy of Mishra's
/// Bauble, was an artifact; the card it became in the graveyard is not.
#[test]
fn a_delayed_trigger_is_not_judged_as_the_card_its_cost_made_of_the_source() {
    let mut s = board(Phase::PostCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let bauble = s
        .add_artifact_from_oracle(P0, "Mishra's Bauble", MISHRAS_BAUBLE)
        .id();
    let copy = s
        .add_enchantment_to_hand_from_oracle(P0, "Copy Artifact", COPY_ARTIFACT)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut r = start(s, P0);

    r.cast(copy)
        .replacement_choice(0)
        .copy_target(bauble)
        .resolve();
    assert!(has_type(&r, copy, CoreType::Artifact), "reach: a copy");
    let look = activate(&mut r, copy, 0, &[TargetRef::Player(P1)]);
    resolve(&mut r, look);
    assert_eq!(zone(&r, copy), Zone::Graveyard);
    assert!(!has_type(&r, copy, CoreType::Artifact));

    r.advance_to_phase(Phase::Upkeep);
    let draw = top(&r);
    assert_eq!(r.state().stack.back().unwrap().source_id, copy);
    if r.state().priority_player == P1 {
        pass(&mut r);
    }
    assert_eq!(offers(&r, tawnos), set(&[draw]));
}

/// CR 113.7a + CR 603.7e: Aetherling's return is from the creature that was
/// exiled, as it last existed, not from the card in exile.
#[test]
fn a_delayed_trigger_is_not_judged_as_the_card_its_effect_exiled() {
    for artifact in [true, false] {
        let mut s = board(Phase::PostCombatMain);
        let tawnos = tawnos(&mut s, P0);
        let echo = echo(&mut s);
        let transmuter = transmuter(&mut s);
        let aetherling = s
            .add_creature_from_oracle(P0, "Aetherling", 4, 5, AETHERLING)
            .with_color(vec![ManaColor::Blue])
            .id();
        let mut r = start(s, P0);

        if artifact {
            let gain_type = activate(&mut r, transmuter, 0, &[object(aetherling)]);
            resolve(&mut r, gain_type);
        }
        assert_eq!(has_type(&r, aetherling, CoreType::Artifact), artifact);
        let exile = activate(&mut r, aetherling, 0, &[]);
        resolve(&mut r, exile);
        assert_eq!(zone(&r, aetherling), Zone::Exile);
        assert!(!has_type(&r, aetherling, CoreType::Artifact));

        r.advance_to_phase(Phase::End);
        let returning = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, aetherling);
        let expected = if artifact {
            set(&[returning])
        } else {
            set(&[])
        };
        assert_eq!(offers(&r, tawnos), expected, "artifact={artifact}");
        assert_eq!(offers(&r, echo), set(&[returning]));
    }
}

/// CR 113.7a + CR 603.7e: a triggered creator's source is read as it last
/// existed too. Norin becomes an artifact with its trigger already on the stack.
#[test]
fn a_delayed_trigger_is_not_judged_as_the_source_was_when_its_creator_triggered() {
    for artifact in [true, false] {
        let mut s = board(Phase::PostCombatMain);
        let tawnos = tawnos(&mut s, P0);
        let echo = echo(&mut s);
        let transmuter = transmuter(&mut s);
        let norin = s
            .add_creature_from_oracle(P0, "Norin the Wary", 2, 1, NORIN)
            .as_legendary()
            .with_color(vec![ManaColor::Red])
            .id();
        let spell = s
            .add_creature_to_hand(P0, "Fugitive Wizard", 1, 1)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut r = start(s, P0);

        let action = casting(&r, spell);
        r.act(action).expect("cast the spell Norin sees");
        assert_eq!(r.state().stack.len(), 2, "reach: the spell and the trigger");
        let exile = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, norin);
        if artifact {
            let gain_type = activate(&mut r, transmuter, 0, &[object(norin)]);
            resolve(&mut r, gain_type);
        }
        assert!(on_stack(&r, exile));
        assert_eq!(has_type(&r, norin, CoreType::Artifact), artifact);
        resolve_all(&mut r);
        assert_eq!(zone(&r, norin), Zone::Exile);
        assert!(!has_type(&r, norin, CoreType::Artifact));

        r.advance_to_phase(Phase::End);
        let returning = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, norin);
        let expected = if artifact {
            set(&[returning])
        } else {
            set(&[])
        };
        assert_eq!(offers(&r, tawnos), expected, "artifact={artifact}");
        assert_eq!(offers(&r, echo), set(&[returning]));
    }
}

/// CR 603.7e + CR 109.5: "you" in a delayed trigger is the player who controlled
/// its creator, also when an opponent controlled the source as it left. P1 takes
/// the creature in response, and it dies; P0's next spell is still copied.
#[test]
fn a_delayed_trigger_still_watches_its_controller_when_a_stolen_source_dies() {
    for activated in [true, false] {
        let mut s = board(Phase::PreCombatMain);
        let creator = if activated {
            s.add_creature_from_oracle(P0, "Loki Laufeyson", 2, 1, LOKI_LAUFEYSON)
                .as_legendary()
                .id()
        } else {
            free(s.add_creature_to_hand_from_oracle(
                P0,
                "Flamehold Grappler",
                3,
                3,
                FLAMEHOLD_GRAPPLER,
            ))
        };
        let steal = instant(&mut s, P1, "Turn Against", TURN_AGAINST);
        let murder = instant(&mut s, P0, "Murder", MURDER);
        let shock = instant(&mut s, P0, "Shock", SHOCK);
        let mut r = start(s, P0);

        let creating = if activated {
            activate(&mut r, creator, 0, &[])
        } else {
            enters_trigger(&mut r, creator)
        };
        pass(&mut r);
        let taken = cast(&mut r, steal, &[object(creator)]);
        resolve(&mut r, taken);
        assert_eq!(r.state().objects[&creator].controller, P1, "reach: stolen");
        let destroy = cast(&mut r, murder, &[object(creator)]);
        resolve(&mut r, destroy);
        assert_eq!(zone(&r, creator), Zone::Graveyard);
        assert!(on_stack(&r, creating), "reach: it left first");
        resolve(&mut r, creating);

        let life = r.state().players[1].life;
        let action = casting(&r, shock);
        r.act(action).expect("cast Shock");
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choose Shock's target");
        assert_eq!(
            r.state().stack.len(),
            2,
            "activated={activated}: Shock and the trigger that copies it"
        );
        resolve_all(&mut r);
        assert_eq!(r.state().players[1].life, life - 4, "activated={activated}");
    }
}

/// CR 113.7a: a source still in its zone is read as it is now. Biotransference
/// makes Inalla an artifact card after Inalla's trigger made the delayed one,
/// also when Inalla was a permanent before it (CR 400.7).
#[test]
fn a_delayed_trigger_of_a_source_that_has_not_moved_since_reads_it_live() {
    for was_permanent in [false, true] {
        let mut s = commander_board(Phase::PostCombatMain);
        let tawnos = tawnos(&mut s, P0);
        let inalla = s
            .add_creature_to_hand_from_oracle(P0, "Inalla, Archmage Ritualist", 4, 5, INALLA)
            .as_legendary()
            .commander()
            .with_mana_cost(ManaCost::zero())
            .id();
        if !was_permanent {
            s.with_commander(inalla);
        }
        let murder = instant(&mut s, P0, "Murder", MURDER);
        let wizard = s
            .add_creature_to_hand(P0, "Fugitive Wizard", 1, 1)
            .with_subtypes(vec!["Human", "Wizard"])
            .with_mana_cost(ManaCost::zero())
            .id();
        let bio = s
            .add_enchantment_to_hand_from_oracle(P0, "Biotransference", BIOTRANSFERENCE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut r = start(s, P0);

        if was_permanent {
            let spell = cast(&mut r, inalla, &[]);
            resolve(&mut r, spell);
            assert_eq!(zone(&r, inalla), Zone::Battlefield, "reach: a permanent");
            let destroy = cast(&mut r, murder, &[object(inalla)]);
            resolve(&mut r, destroy);
        }
        assert_eq!(zone(&r, inalla), Zone::Command);
        enters_trigger_from(&mut r, wizard, inalla);
        fund(&mut r);
        resolve_all(&mut r);
        assert!(!has_type(&r, inalla, CoreType::Artifact));
        let spell = cast(&mut r, bio, &[]);
        resolve(&mut r, spell);
        assert!(has_type(&r, inalla, CoreType::Artifact));

        r.advance_to_phase(Phase::End);
        let exile = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, inalla);
        assert_eq!(zone(&r, inalla), Zone::Command);
        assert_eq!(
            offers(&r, tawnos),
            set(&[exile]),
            "was_permanent={was_permanent}"
        );
    }
}

// ---- V15: a departed commander --------------------------------------------

/// CR 903.3 + CR 903.9a: the commander designation is still there when a dies
/// trigger looks back at the commander that died.
#[test]
fn sauron_is_tempted_when_a_commander_dies() {
    let mut s = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    s.at_phase(Phase::PreCombatMain);
    s.add_creature_from_oracle(P0, "Sauron, Lord of the Rings", 9, 9, SAURON)
        .as_legendary();
    let bears = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let commander = s
        .add_creature(P1, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .commander()
        .id();
    let blades = [(); 2].map(|()| instant(&mut s, P0, "Doom Blade", DOOM_BLADE));
    let mut r = start(s, P0);

    for (blade, victim, level) in [(blades[0], bears, None), (blades[1], commander, Some(1))] {
        let destroy = cast(&mut r, blade, &[object(victim)]);
        resolve(&mut r, destroy);
        resolve_all(&mut r);
        assert_ne!(zone(&r, victim), Zone::Battlefield, "reach: it died");
        assert_eq!(r.state().ring_level.get(&P0).copied(), level);
    }
}

// ---- V16: a dungeon room --------------------------------------------------

/// CR 309.4c + CR 109.2c + CR 202.2b: the source of a room ability is the
/// dungeon card in the command zone, which is colorless and no artifact.
#[test]
fn a_room_ability_has_its_colorless_dungeon_as_the_source() {
    let mut s = board(Phase::PreCombatMain);
    let archaic = s
        .add_creature_from_oracle(P0, "Abstruse Archaic", 3, 4, ABSTRUSE_ARCHAIC)
        .id();
    let tawnos = tawnos(&mut s, P0);
    let echo = echo(&mut s);
    let dungeoneer = s
        .add_creature_to_hand_from_oracle(P0, "Veteran Dungeoneer", 3, 4, VETERAN_DUNGEONEER)
        .with_color(vec![ManaColor::White])
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut r = start(s, P0);

    enters_trigger(&mut r, dungeoneer);
    while !matches!(r.state().waiting_for, WaitingFor::ChooseDungeon { .. }) {
        pass(&mut r);
    }
    r.act(GameAction::ChooseDungeon {
        dungeon: DungeonId::LostMineOfPhandelver,
    })
    .expect("enter the dungeon");
    let room = top(&r);
    assert_eq!(r.state().stack.len(), 1, "reach: only Cave Entrance");
    assert_eq!(offers(&r, archaic), set(&[room]));
    assert_eq!(offers(&r, tawnos), set(&[]));
    assert_eq!(offers(&r, echo), set(&[]));

    let copying = activate(&mut r, archaic, 0, &[object(room)]);
    resolve(&mut r, copying);
    let copy = top(&r);
    assert!(copy != room && on_stack(&r, room), "reach: copied");
    // Cave Entrance: "Scry 1", once for the copy and once for the original.
    for ability in [copy, room] {
        while on_stack(&r, ability) {
            pass(&mut r);
        }
        assert!(
            matches!(&r.state().waiting_for, WaitingFor::ScryChoice { cards, .. } if cards.len() == 1),
            "{:?}",
            r.state().waiting_for
        );
        step(&mut r);
    }
}

// ---- V17: a source in the hand --------------------------------------------

/// CR 113.7a + CR 702.29a: Biotransference makes the graveyard card an artifact.
/// The card that was cycled was none, and became none later.
#[test]
fn a_cycled_card_is_not_judged_as_the_graveyard_card() {
    let mut s = board(Phase::PreCombatMain);
    let tawnos = tawnos(&mut s, P0);
    let echo = echo(&mut s);
    s.add_artifact_from_oracle(P0, "Vedalken Orrery", VEDALKEN_ORRERY);
    let biotransference = s
        .add_enchantment_to_hand_from_oracle(P0, "Biotransference", BIOTRANSFERENCE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let [before, after] = [(); 2].map(|()| {
        s.add_creature_to_hand_from_oracle(P0, "Barkhide Mauler", 4, 4, BARKHIDE_MAULER)
            .with_color(vec![ManaColor::Green])
            .id()
    });
    let mut r = start(s, P0);

    let was_no_artifact = cycle(&mut r, before);
    let enchantment = cast(&mut r, biotransference, &[]);
    resolve(&mut r, enchantment);
    assert!(on_stack(&r, was_no_artifact));
    assert!(has_type(&r, before, CoreType::Artifact), "reach: changed");
    assert_eq!(offers(&r, tawnos), set(&[]));
    assert_eq!(offers(&r, echo), set(&[was_no_artifact]));

    let was_artifact = cycle(&mut r, after);
    assert_eq!(offers(&r, tawnos), set(&[was_artifact]));
}

/// CR 608.2b + CR 702.57b: the revealed card is discarded while Echo's ability
/// targets its forecast.
#[test]
fn a_discarded_forecast_card_is_still_a_creature_source() {
    for discarded in [true, false] {
        let mut s = board(Phase::Upkeep);
        let echo = echo(&mut s);
        let tawnos = tawnos(&mut s, P0);
        let pride = s
            .add_creature_to_hand_from_oracle(P0, "Pride of the Clouds", 1, 1, PRIDE_OF_THE_CLOUDS)
            .with_color(vec![ManaColor::White, ManaColor::Blue])
            .id();
        let charm = instant(&mut s, P1, "Funeral Charm", FUNERAL_CHARM);
        let mut r = start(s, P0);

        let forecast = activate(&mut r, pride, 0, &[]);
        assert_eq!(offers(&r, echo), set(&[forecast]));
        let copying = activate(&mut r, echo, 0, &[object(forecast)]);
        if discarded {
            pass(&mut r);
            r.cast(charm).modes(&[0]).target_player(P0).commit();
            resolve(&mut r, charm);
            assert_eq!(zone(&r, pride), Zone::Graveyard, "reach: discarded");
            assert_eq!(offers(&r, tawnos), set(&[]));
        }
        resolve(&mut r, copying);
        resolve_all(&mut r);
        let birds = r.state().battlefield.iter();
        let birds = birds.filter(|id| r.state().objects[id].name == "Bird");
        assert_eq!(birds.count(), 2, "discarded={discarded}");
    }
}

// ---- V18: a copier that left and returned ---------------------------------

/// CR 400.7: the returned Dynamo is another legendary source than the one that
/// activated, in both directions, and the same as itself.
#[test]
fn another_source_is_told_apart_by_incarnation() {
    let mut s = board(Phase::PreCombatMain);
    let dynamo = dynamo(&mut s);
    let reveka = reveka(&mut s);
    let echo = echo(&mut s);
    let incision = instant(&mut s, P0, "Planar Incision", PLANAR_INCISION);
    let burst = instant(&mut s, P0, "Burst of Energy", BURST_OF_ENERGY);
    let mut r = start(s, P0);

    let ping = activate(&mut r, reveka, 0, &[TargetRef::Player(P1)]);
    let by_old = activate(&mut r, dynamo, 0, &[object(ping)]);
    let blink = cast(&mut r, incision, &[object(dynamo)]);
    resolve(&mut r, blink);
    assert!(on_stack(&r, ping) && on_stack(&r, by_old));
    assert_eq!(offers(&r, dynamo), set(&[ping, by_old]));

    let by_new = activate(&mut r, dynamo, 0, &[object(by_old)]);
    let untap = cast(&mut r, burst, &[object(dynamo)]);
    resolve(&mut r, untap);
    assert!(!r.state().objects[&dynamo].tapped && on_stack(&r, by_new));
    assert_eq!(offers(&r, dynamo), set(&[ping, by_old]));

    // CR 707.10b: Echo's copy of the old Dynamo's ability has the old Dynamo as
    // its source, so the new Dynamo's ability is from another one.
    let copying = activate(&mut r, echo, 0, &[object(by_old)]);
    while on_stack(&r, copying) {
        pass(&mut r);
    }
    let WaitingFor::CopyRetarget { target_slots, .. } = &r.state().waiting_for else {
        panic!("{:?}", r.state().waiting_for);
    };
    let choices: BTreeSet<_> = target_slots[0]
        .legal_alternatives
        .iter()
        .chain(&target_slots[0].current)
        .map(object_id)
        .collect();
    assert_eq!(choices, set(&[ping, by_new]));

    // The new Dynamo's ability resolves: its target is still legal.
    resolve(&mut r, copying);
    let echoed = top(&r);
    resolve(&mut r, echoed);
    while on_stack(&r, by_new) {
        let id = top(&r);
        resolve(&mut r, id);
        if id == by_new {
            let copy = top(&r);
            assert!(![by_old, ping].contains(&copy), "copied");
        }
    }
}

/// CR 400.7j: an ability that discards its own card still finds it, so "other
/// cards" in that ability's text excludes it.
#[test]
fn a_card_discarded_for_its_own_ability_is_no_other_card() {
    let mut s = board(Phase::PreCombatMain);
    let calim = |card: &mut CardBuilder<'_>| {
        card.from_oracle_text_with_keywords(&["Flying", "Ward"], CALIM)
            .as_legendary()
            .with_subtypes(vec!["Djinn", "Noble"])
            .with_color(vec![ManaColor::Blue])
            .id()
    };
    let name = "Calim, Djinn Emperor";
    let source = calim(&mut s.add_creature_to_hand(P0, name, 5, 6));
    let others = [(); 2].map(|()| calim(&mut s.add_creature_to_graveyard(P0, name, 5, 6)));
    let mut r = start(s, P0);

    fund(&mut r);
    let action = activation(&r, source, 0);
    r.act(action).expect("activate");
    let breath = r.state().stack[0].id;
    assert_eq!(zone(&r, source), Zone::Graveyard, "reach: discarded");
    while on_stack(&r, breath) {
        step(&mut r);
    }
    step(&mut r);
    let WaitingFor::EffectZoneChoice { cards, .. } = &r.state().waiting_for else {
        panic!("{:?}", r.state().waiting_for);
    };
    assert_eq!(cards, &others);

    r.act(GameAction::SelectCards {
        cards: vec![others[0]],
    })
    .expect("exile the other Calim");
    resolve_all(&mut r);
    assert_eq!(zone(&r, others[0]), Zone::Exile);
    assert_eq!(zone(&r, source), Zone::Battlefield);
}

// ---- V19: unearth ---------------------------------------------------------

/// CR 603.7e + CR 400.7j: the exile trigger is from the graveyard card whose
/// ability created it, and its instruction finds the permanent that returned.
#[test]
fn green_slime_spares_the_permanent_unearth_returned() {
    for (countered, still_artifact) in [(true, true), (true, false), (false, true)] {
        let mut s = board(Phase::PostCombatMain);
        let mutt = s
            .add_creature_to_graveyard(P1, "Scrapwork Mutt", 2, 1)
            .as_artifact_creature()
            .from_oracle_text_with_keywords(&["Unearth"], SCRAPWORK_MUTT)
            .id();
        let tawnos = tawnos(&mut s, P1);
        let rod = rod(&mut s, P1);
        let transmuter = s
            .add_creature_from_oracle(P1, "Neurok Transmuter", 2, 2, NEUROK_TRANSMUTER)
            .id();
        let slime = green_slime_in_hand(&mut s);
        let mut r = start(s, P1);

        let unearth = activate(&mut r, mutt, 0, &[]);
        resolve(&mut r, unearth);
        resolve_all(&mut r);
        assert_eq!(zone(&r, mutt), Zone::Battlefield, "reach: unearthed");
        r.advance_to_phase(Phase::End);
        let exile = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, mutt);
        if !still_artifact {
            let lose_type = activate(&mut r, transmuter, 1, &[object(mutt)]);
            resolve(&mut r, lose_type);
        }
        assert_eq!(has_type(&r, mutt, CoreType::Artifact), still_artifact);
        assert_eq!(offers(&r, tawnos), set(&[exile]));

        if countered {
            let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P0)]);
            pass(&mut r);
            slime_prompt(&mut r, slime);
            assert_eq!(prompt_targets(&r), Some(set(&[exile, zap])));
            let counter = choose(&mut r, exile);
            resolve(&mut r, counter);
            assert!(!on_stack(&r, exile) && on_stack(&r, zap));
        } else {
            resolve(&mut r, exile);
        }
        let expected = if countered {
            Zone::Battlefield
        } else {
            Zone::Exile
        };
        assert_eq!(zone(&r, mutt), expected, "countered={countered}");
    }
}

/// CR 113.7a + CR 603.7e: the graveyard card that was unearthed keeps its own
/// characteristics. What changes only permanents does not reach it, also not once
/// the step has changed.
#[test]
fn an_unearth_trigger_is_not_judged_as_the_returned_permanent() {
    for evening in [true, false] {
        let mut s = board(Phase::PostCombatMain);
        let weaver = weaver(&mut s);
        let echo = echo(&mut s);
        if evening {
            s.add_enchantment_from_oracle(P0, "Enchanted Evening", ENCHANTED_EVENING);
        }
        let zombie = s
            .add_creature_to_graveyard(P0, "Dregscape Zombie", 2, 1)
            .from_oracle_text_with_keywords(&["Unearth"], DREGSCAPE_ZOMBIE)
            .with_color(vec![ManaColor::Black])
            .id();
        let mut r = start(s, P0);
        let unearth = activate(&mut r, zombie, 0, &[]);
        assert_eq!(offers(&r, weaver), set(&[]));
        resolve(&mut r, unearth);
        assert_eq!(has_type(&r, zombie, CoreType::Enchantment), evening);
        r.advance_to_phase(Phase::End);
        let exile = top(&r);
        assert_eq!(offers(&r, echo), set(&[exile]));
        assert_eq!(offers(&r, weaver), set(&[]), "evening={evening}");
    }

    let mut s = board(Phase::PostCombatMain);
    let archaic = s
        .add_creature_from_oracle(P0, "Abstruse Archaic", 3, 4, ABSTRUSE_ARCHAIC)
        .id();
    s.add_enchantment_from_oracle(P0, "Leyline of the Guildpact", LEYLINE_OF_THE_GUILDPACT);
    let mutt = s
        .add_creature_to_graveyard(P0, "Scrapwork Mutt", 2, 1)
        .as_artifact_creature()
        .from_oracle_text_with_keywords(&["Unearth"], SCRAPWORK_MUTT)
        .id();
    let mut r = start(s, P0);
    let unearth = activate(&mut r, mutt, 0, &[]);
    resolve(&mut r, unearth);
    resolve_all(&mut r);
    assert_eq!(r.state().objects[&mutt].color.len(), 5, "reach");
    r.advance_to_phase(Phase::End);
    let exile = top(&r);
    assert_eq!(offers(&r, archaic), set(&[exile]));
}

/// CR 113.7 + CR 603.7e: a creator that stayed where it was is still the source,
/// so the counter's rider destroys it.
#[test]
fn green_slime_destroys_the_creator_of_a_countered_delayed_trigger() {
    let mut s = board(Phase::PostCombatMain);
    let assembler = s
        .add_creature_from_oracle(P1, "Cogwork Assembler", 2, 3, COGWORK_ASSEMBLER)
        .as_artifact_creature()
        .id();
    let rod = rod(&mut s, P1);
    let slime = green_slime_in_hand(&mut s);
    let mut r = start(s, P1);

    for _ in 0..2 {
        fund(&mut r);
    }
    let build = activate(&mut r, assembler, 0, &[object(rod)]);
    resolve(&mut r, build);
    r.advance_to_phase(Phase::End);
    let exile = top(&r);
    let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P0)]);
    pass(&mut r);
    slime_prompt(&mut r, slime);
    let counter = choose(&mut r, exile);
    resolve(&mut r, counter);
    assert!(!on_stack(&r, exile) && on_stack(&r, zap));
    assert_eq!(zone(&r, assembler), Zone::Graveyard);
}

// ---- V20: a commander in a merged permanent -------------------------------

/// CR 903.3c + CR 603.10a: a permanent with a commander merged into it is a
/// commander, now and when a dies trigger looks back at it. CR 731.3: the cards
/// are separate again afterwards, and only Brokkos is one.
#[test]
fn a_merged_permanent_with_a_commander_is_a_commander() {
    for (commander, side) in [
        (true, MergeSide::Bottom),
        (true, MergeSide::Top),
        (false, MergeSide::Bottom),
        (false, MergeSide::Top),
    ] {
        let mut s = commander_board(Phase::PreCombatMain);
        let dynamo = dynamo(&mut s);
        let echo = echo(&mut s);
        let reveka = reveka(&mut s);
        let brokkos = brokkos_in_hand(&mut s, commander);
        s.add_creature_from_oracle(P1, "Sauron, Lord of the Rings", 9, 9, SAURON)
            .as_legendary();
        let murder = instant(&mut s, P1, "Murder", MURDER);
        let mut r = start(s, P0);
        assert!(!controls_any_commander(r.state(), P0));

        mutate(&mut r, brokkos, reveka, side);
        assert_eq!(r.state().objects[&reveka].merged_components.len(), 2);
        assert_eq!(controls_any_commander(r.state(), P0), commander);
        assert_eq!(controls_own_commander(r.state(), P0), commander);

        // The abilities are listed from the top card down; Brokkos has one other.
        let nth = usize::from(side == MergeSide::Top);
        let ping = activate(&mut r, reveka, nth, &[TargetRef::Player(P1)]);
        let expected = if commander { set(&[]) } else { set(&[ping]) };
        assert_eq!(offers(&r, echo), set(&[ping]));
        assert_eq!(offers(&r, dynamo), expected, "{side:?} {commander}");

        pass(&mut r);
        let destroy = cast(&mut r, murder, &[object(reveka)]);
        resolve(&mut r, destroy);
        while top(&r) != ping {
            let trigger = top(&r);
            resolve(&mut r, trigger);
        }
        assert_eq!(zone(&r, reveka), Zone::Graveyard, "reach: it died");
        let level = commander.then_some(1);
        assert_eq!(r.state().ring_level.get(&P1).copied(), level, "{side:?}");
        // CR 608.2h: the pending activation is still a commander's.
        assert_eq!(offers(&r, dynamo), expected, "{side:?} {commander}");
        let is_commander = |id| r.state().objects[&id].is_commander_object();
        assert!(!is_commander(reveka));
        assert_eq!(is_commander(brokkos), commander);
        assert!(!controls_any_commander(r.state(), P0));
    }
}

/// CR 731.2c + CR 903.3c + CR 113.7a: the source became a commander after its
/// delayed trigger was made, and is read as it last existed.
#[test]
fn a_source_that_became_a_commander_before_it_died_was_one() {
    for commander in [true, false] {
        let mut s = commander_board(Phase::PostCombatMain);
        let dynamo = dynamo(&mut s);
        let echo = echo(&mut s);
        let abuelo = s
            .add_creature(P0, "Abuelo, Ancestral Echo", 2, 2)
            .from_oracle_text_with_keywords(&["Flying", "Ward"], ABUELO)
            .as_legendary()
            .with_subtypes(vec!["Spirit"])
            .with_color(vec![ManaColor::White, ManaColor::Blue])
            .id();
        let blinked = s.add_creature(P0, "Fugitive Wizard", 1, 1).id();
        let brokkos = brokkos_in_hand(&mut s, commander);
        let murder = instant(&mut s, P0, "Murder", MURDER);
        let mut r = start(s, P0);

        let exile = activate(&mut r, abuelo, 0, &[object(blinked)]);
        resolve(&mut r, exile);
        assert_eq!(zone(&r, blinked), Zone::Exile, "reach: blinked");
        mutate(&mut r, brokkos, abuelo, MergeSide::Bottom);
        let destroy = cast(&mut r, murder, &[object(abuelo)]);
        resolve(&mut r, destroy);
        assert_eq!(zone(&r, abuelo), Zone::Graveyard, "reach: it died");

        r.advance_to_phase(Phase::End);
        let returning = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, abuelo);
        assert_eq!(offers(&r, echo), set(&[returning]));
        let expected = if commander {
            set(&[])
        } else {
            set(&[returning])
        };
        assert_eq!(offers(&r, dynamo), expected, "commander={commander}");
    }
}

/// CR 903.3c: a game saved before merged permanents carried the designation.
#[test]
fn an_older_save_keeps_its_merged_commander() {
    for commander in [true, false] {
        let mut s = commander_board(Phase::PreCombatMain);
        let reveka = reveka(&mut s);
        let brokkos = brokkos_in_hand(&mut s, commander);
        let mut r = start(s, P0);
        mutate(&mut r, brokkos, reveka, MergeSide::Bottom);

        let merged = r.state_mut().objects.get_mut(&reveka).unwrap();
        merged.commander_component = false;
        let json = serde_json::to_string(&PersistedGameState::capture(r.state().clone())).unwrap();
        assert!(!json.contains("commander_component"), "reach: older shape");
        let restored = serde_json::from_str::<PersistedGameState>(&json)
            .unwrap()
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .unwrap()
            .finalize_after_rehydration(|_| Ok(()))
            .unwrap();
        assert_eq!(controls_any_commander(&restored, P0), commander);
    }
}

/// CR 903.3c + CR 113.7a: the source was a commander when it left, also for a
/// trigger that fires two turns later.
#[test]
fn a_departed_merged_commander_is_one_on_a_later_turn() {
    for commander in [true, false] {
        let mut s = commander_board(Phase::PostCombatMain);
        let dynamo = dynamo(&mut s);
        let echo = echo(&mut s);
        let obzedat = s
            .add_creature_from_oracle(P0, "Obzedat, Ghost Council", 5, 5, OBZEDAT)
            .as_legendary()
            .with_subtypes(vec!["Spirit", "Advisor"])
            .with_color(vec![ManaColor::White, ManaColor::Black])
            .id();
        let brokkos = brokkos_in_hand(&mut s, commander);
        let mut r = start(s, P0);
        mutate(&mut r, brokkos, obzedat, MergeSide::Bottom);

        r.advance_to_phase(Phase::End);
        let exile = top(&r);
        resolve(&mut r, exile);
        assert_eq!(zone(&r, obzedat), Zone::Exile, "reach: exiled");
        let turn = r.state().turn_number;
        while r.state().turn_number < turn + 2 {
            step(&mut r);
        }
        let returning = top(&r);
        assert_eq!(r.state().stack.back().unwrap().source_id, obzedat);
        assert_eq!(offers(&r, echo), set(&[returning]));
        let expected = if commander {
            set(&[])
        } else {
            set(&[returning])
        };
        assert_eq!(offers(&r, dynamo), expected, "commander={commander}");
    }
}

// ---- V21: a counter's rider and a phased-out source -----------------------

/// CR 702.26b: a phased-out permanent is treated as though it doesn't exist, so
/// "destroy that permanent" and "loses all abilities" pass it by.
#[test]
fn a_counter_rider_does_not_reach_a_phased_out_source() {
    for phased_out in [true, false] {
        for (name, text) in [
            ("Green Slime", GREEN_SLIME),
            ("Tishana's Tidebinder", TIDEBINDER),
        ] {
            let mut s = board(Phase::PreCombatMain);
            let rod = rod(&mut s, P1);
            let other = pyromancer(&mut s, P1);
            let omen = omen_in_hand(&mut s, P1);
            let ripple = instant(&mut s, P1, "Reality Ripple", REALITY_RIPPLE);
            let counterer = free(s.add_creature_to_hand_from_oracle(P0, name, 2, 2, text));
            let mut r = start(s, P1);

            // A second legal target, so that the trigger's target is a choice.
            enters_trigger(&mut r, omen);
            activate(&mut r, other, 0, &[TargetRef::Player(P0)]);
            let zap = activate(&mut r, rod, 0, &[TargetRef::Player(P0)]);
            if phased_out {
                let phase_out = cast(&mut r, ripple, &[object(rod)]);
                resolve(&mut r, phase_out);
            }
            assert_eq!(r.state().objects[&rod].is_phased_out(), phased_out);
            pass(&mut r);
            slime_prompt(&mut r, counterer);
            let counter = choose(&mut r, zap);
            resolve(&mut r, counter);
            assert!(!on_stack(&r, zap), "countered");

            let rod = &r.state().objects[&rod];
            let expected = if name == "Green Slime" && !phased_out {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            };
            assert_eq!(rod.zone, expected, "{name} phased_out={phased_out}");
            if name != "Green Slime" {
                assert_eq!(rod.abilities.is_empty(), !phased_out, "{name}");
            }
        }
    }
}
