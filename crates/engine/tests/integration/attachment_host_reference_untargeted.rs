//! "Enchanted creature" / "equipped creature" in an Aura's or Equipment's own
//! ability names its host; it is not a target (phase-rs/phase#9824).
//!
//! CR 115.10a: an object affected by a spell or ability is a target only if the
//! text identifies it with the word "target". CR 303.4b / CR 301.5a + CR 301.5f:
//! "enchanted"/"equipped" names whatever the source is attached to. CR 115.1b: an
//! Aura spell is targeted, but an Aura permanent targets nothing. So such an
//! instruction never makes its host "become the target" (no ward trigger, CR
//! 702.21a), is not stopped by shroud/hexproof (CR 702.18a / CR 702.11b), and
//! reads its host when it resolves. The host is used only when it is provably
//! the object the source is, or (by the source's own last known information,
//! CR 608.2h) was, attached to and hasn't moved since; otherwise the
//! instruction does nothing.
//!
//! Oracle text below is verbatim from Scryfall `cards/named`.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityDefinition, Effect, TargetChoiceTiming, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget, WardCost};
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MALFUNCTION: &str = "Enchant artifact or creature\nWhen this Aura enters, tap enchanted permanent.\nEnchanted permanent doesn't untap during its controller's untap step.";
const CLAUSTROPHOBIA: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature doesn't untap during its controller's untap step.";
const BIND_THE_MONSTER: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature. It deals damage to you equal to its power.\nEnchanted creature doesn't untap during its controller's untap step.";
const FATAL_ATTRACTION: &str = "Enchant creature\nWhen this Aura enters, it deals 2 damage to enchanted creature.\nAt the beginning of your upkeep, this Aura deals 4 damage to enchanted creature.";
const PEMMINS_AURA: &str = "Enchant creature\n{U}: Untap enchanted creature.\n{U}: Enchanted creature gains flying until end of turn.\n{U}: Enchanted creature gains shroud until end of turn. (It can't be the target of spells or abilities.)\n{1}: Enchanted creature gets +1/-1 or -1/+1 until end of turn.";
const CLOAK_OF_THE_PHILOSOPHER: &str =
    "Equipped creature gets +1/+1.\n{2}: Untap equipped creature.\nEquip {2}";
const PARALLAX_DEMENTIA_LEAVES: &str = "Enchant creature\nEnchanted creature gets +3/+2.\nWhen this Aura leaves the battlefield, destroy enchanted creature. That creature can't be regenerated.";
const NURTURING_LICID: &str = "{G}, {T}: This creature loses this ability and becomes an Aura enchantment with enchant creature. Attach it to target creature. You may pay {G} to end this effect.\n{G}: Regenerate enchanted creature.";
const FRENZIED_FUGUE: &str = "Enchant permanent\nWhen this Aura enters and at the beginning of your upkeep, gain control of enchanted permanent until end of turn. Untap that permanent. It gains haste until end of turn.";
const MAROONED: &str = "Enchant artifact or creature\nWhen this Aura enters, you may pay {3}. If you do, tap enchanted permanent.\nEnchanted permanent doesn't untap during its controller's untap step and can't be beamed up.";
const SWORD_OF_THE_PARUNS: &str = "As long as equipped creature is tapped, tapped creatures you control get +2/+0.\nAs long as equipped creature is untapped, untapped creatures you control get +0/+2.\n{3}: You may tap or untap equipped creature.\nEquip {3}";
const SUN_CLASP: &str =
    "Enchant creature\nEnchanted creature gets +1/+3.\n{W}: Return enchanted creature to its owner's hand.";
const VANISHING: &str = "Enchant creature\n{U}{U}: Enchanted creature phases out. (While it's phased out, it's treated as though it doesn't exist. It phases in before its controller untaps during their next untap step.)";
const SHATTERED_EGO: &str = "Enchant creature\nEnchanted creature gets -3/-0.\n{3}{U}{U}: Put enchanted creature into its owner's library third from the top.";
const JUNK_JET: &str = "When this Equipment enters, create a Junk token. (It's an artifact with \"{T}, Sacrifice this token: Exile the top card of your library. You may play that card this turn. Activate only as a sorcery.\")\n{3}, Sacrifice another artifact: Double equipped creature's power until end of turn.\nEquip {1}";
const FOLLOWED_FOOTSTEPS: &str = "Enchant creature\nAt the beginning of your upkeep, create a token that's a copy of enchanted creature.";
const CONVENIENT_TARGET: &str = "Enchant creature\nWhen this Aura enters, suspect enchanted creature. (It has menace and can't block.)\nEnchanted creature gets +1/+1.\n{2}{R}: Return this card from your graveyard to your hand.";
const ASSAULT_SUIT: &str = "Equipped creature gets +2/+2, has haste, can't attack you or planeswalkers you control, and can't be sacrificed.\nAt the beginning of each opponent's upkeep, you may have that player gain control of equipped creature until end of turn. If you do, untap it.\nEquip {3}";
const OBSERVED_STASIS: &str = "Flash\nEnchant creature an opponent controls\nWhen this Aura enters, remove enchanted creature from combat. Then draw a card for each tapped creature its controller controls.\nEnchanted creature loses all abilities and can't attack or block.";
const LAST_VOYAGE: &str = "When this enchantment enters, you may put a name sticker on it, then it becomes an Aura with enchant creature. Return a creature card from your graveyard to the battlefield and attach this Aura to it.\nEnchanted creature gets +2/+0 for each name sticker on this Aura with seven or fewer letters.\nWhen this Aura leaves the battlefield, sacrifice enchanted creature.";
const PENUMBRA_UMBRA: &str = "Enchant creature you control\nWhen Penumbra Umbra is put into a graveyard from the battlefield, create a token that's a copy of enchanted creature, except the token is black.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";
const CAPTIVATING_GLANCE: &str = "Enchant creature\nAt the beginning of your end step, clash with an opponent. If you win, gain control of enchanted creature. Otherwise, that player gains control of enchanted creature. (Each clashing player reveals the top card of their library, then puts that card on their choice of the top or bottom. A player wins if their card had a greater mana value.)";
const STAMINA: &str = "Enchant creature\nEnchanted creature has vigilance.\nSacrifice this Aura: Regenerate enchanted creature.";
const EPHARAS_ENLIGHTENMENT: &str = "Enchant creature\nWhen this Aura enters, put a +1/+1 counter on enchanted creature.\nEnchanted creature has flying.\nWhenever a creature you control enters, you may return this Aura to its owner's hand.";
const HELM_OF_THE_HOST: &str = "At the beginning of combat on your turn, create a token that's a copy of equipped creature, except the token isn't legendary. That token gains haste.\nEquip {5}";
const FALL_FROM_FAVOR: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature and you become the monarch.\nEnchanted creature doesn't untap during its controller's untap step unless that player is the monarch.";
const ORCISH_MINE: &str = "Enchant land\nThis Aura enters with three ore counters on it.\nAt the beginning of your upkeep and whenever enchanted land becomes tapped, remove an ore counter from this Aura.\nWhen the last ore counter is removed from this Aura, destroy enchanted land and this Aura deals 2 damage to that land's controller.";
const ENCHANTED_RIVERS_GRASP: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature and remove all counters from it.\nEnchanted creature loses all abilities and doesn't untap during its controller's untap step.";
const HONEST_WORK: &str = "Enchant creature an opponent controls\nWhen this Aura enters, tap enchanted creature and remove all counters from it.\nEnchanted creature loses all abilities and is a Citizen with base power and toughness 1/1 and \"{T}: Add {C}\" named Humble Merchant. (It loses all other creature types and names.)";
const STUNNING_STRIKE: &str = "Flash\nEnchant creature\nWhen this Aura enters, tap enchanted creature and remove it from combat.\nAs long as enchanted creature isn't legendary, it doesn't untap during its controller's untap step.";
const VENARIAN_GOLD: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature and put X sleep counters on it.\nEnchanted creature doesn't untap during its controller's untap step if it has a sleep counter on it.\nAt the beginning of the upkeep of enchanted creature's controller, remove a sleep counter from that creature.";
const INFINITE_COURSEWORK: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature. It becomes unprepared.\nEnchanted creature loses all abilities and doesn't untap during its controller's untap step.";
const KITNAP: &str = "Gift a card (You may promise an opponent a gift as you cast this spell. If you do, when it enters, they draw a card.)\nEnchant creature\nWhen this Aura enters, tap enchanted creature. If the gift wasn't promised, put three stun counters on it.\nYou control enchanted creature.";
const WELLSPRING: &str = "Enchant land\nWhen this Aura enters, gain control of enchanted land until end of turn.\nAt the beginning of your upkeep, untap enchanted land. You gain control of that land until end of turn.";
const AIRTIGHT_ALIBI: &str = "Flash\nEnchant creature\nWhen this Aura enters, untap enchanted creature. It gains hexproof until end of turn. If it's suspected, it's no longer suspected.\nEnchanted creature gets +2/+2 and can't become suspected.";
const COCOON: &str = "Enchant creature you control\nWhen this Aura enters, tap enchanted creature and put three pupa counters on this Aura.\nEnchanted creature doesn't untap during your untap step if this Aura has a pupa counter on it.\nAt the beginning of your upkeep, remove a pupa counter from this Aura. If you can't, sacrifice it, put a +1/+1 counter on enchanted creature, and that creature gains flying.";
const DISAPPEAR: &str =
    "Enchant creature\n{U}: Return enchanted creature and this Aura to their owners' hands.";
const HOLD_FOR_QUESTIONING: &str = "Enchant creature or planeswalker\nWhen this Aura enters, tap enchanted permanent and investigate. (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")\nEnchanted permanent doesn't untap during its controller's untap step and its activated abilities can't be activated.";
const MESMERIZING_DOSE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature, then proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)\nEnchanted creature doesn't untap during its controller's untap step.";
const SLEEP_WITH_THE_FISHES: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature and you create a 1/1 blue Fish creature token with \"This token can't be blocked.\"\nEnchanted creature doesn't untap during its controller's untap step.";
const SO_SHINY: &str = "Enchant creature\nWhen this Aura enters, if you control a token, tap enchanted creature, then scry 2.\nEnchanted creature doesn't untap during its controller's untap step.";
const MECHANIZED_PRODUCTION: &str = "Enchant artifact you control\nAt the beginning of your upkeep, create a token that's a copy of enchanted artifact. Then if you control eight or more artifacts with the same name as one another, you win the game.";
const MARK_OF_EVICTION: &str = "Enchant creature\nAt the beginning of your upkeep, return enchanted creature and all Auras attached to that creature to their owners' hands.";
const TAMIYOS_COMPLEATION: &str = "Flash\nEnchant artifact, creature, or planeswalker\nWhen this Aura enters, tap enchanted permanent. If it's an Equipment, unattach it.\nEnchanted permanent loses all abilities and doesn't untap during its controller's untap step.";
const SNAKESKIN_VEIL: &str = "Put a +1/+1 counter on target creature you control. It gains hexproof until end of turn. (It can't be the target of spells or abilities your opponents control.)";
const SLIP_OUT_THE_BACK: &str = "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)";
const LIGHTNING_GREAVES: &str = "Equipped creature has haste and shroud. (It can't be the target of spells or abilities.)\nEquip {0}";

const DRAMATIC_ACCUSATION: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature doesn't untap during its controller's untap step.\n{U}{U}: Shuffle enchanted creature into its owner's library.";

const DOOM_BLADE: &str = "Destroy target nonblack creature.";
const CHOKING_RESTRAINTS: &str = "Enchant creature\nEnchanted creature can't attack or block.\n{3}{W}{W}, Sacrifice this Aura: Exile enchanted creature.";
const KRASIS_INCUBATION: &str = "Enchant creature\nEnchanted creature can't attack or block, and its activated abilities can't be activated.\n{1}{G}{U}, Return this Aura to its owner's hand: Put two +1/+1 counters on enchanted creature.";
const CROWN_OF_ASCENSION: &str = "Enchant creature\nEnchanted creature has flying.\nSacrifice this Aura: Enchanted creature and other creatures that share a creature type with it gain flying until end of turn.";
const CROWN_OF_AWE: &str = "Enchant creature\nEnchanted creature has protection from black and from red.\nSacrifice this Aura: Enchanted creature and other creatures that share a creature type with it gain protection from black and from red until end of turn.";
const CROWN_OF_FURY: &str = "Enchant creature\nEnchanted creature gets +1/+0 and has first strike.\nSacrifice this Aura: Enchanted creature and other creatures that share a creature type with it get +1/+0 and gain first strike until end of turn.";
const CROWN_OF_SUSPICION: &str = "Enchant creature\nEnchanted creature gets +2/-1.\nSacrifice this Aura: Enchanted creature and other creatures that share a creature type with it get +2/-1 until end of turn.";
const CROWN_OF_VIGOR: &str = "Enchant creature\nEnchanted creature gets +1/+1.\nSacrifice this Aura: Enchanted creature and other creatures that share a creature type with it get +1/+1 until end of turn.";
const BRIAR_SHIELD: &str = "Enchant creature\nEnchanted creature gets +1/+1.\nSacrifice this Aura: Enchanted creature gets +3/+3 until end of turn.";
const MANTLE_OF_LEADERSHIP: &str = "Flash (You may cast this spell any time you could cast an instant.)\nEnchant creature\nWhenever a creature enters, enchanted creature gets +2/+2 until end of turn.";
const WINGS_OF_HUBRIS: &str = "Equipped creature has flying.\nSacrifice this Equipment: Equipped creature can't be blocked this turn. Sacrifice it at the beginning of the next end step.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";
const ARMS_RACE: &str = "{3}{R}: You may put an artifact card from your hand onto the battlefield. That artifact gains haste. Sacrifice it at the beginning of the next end step.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const THREATEN: &str = "Untap target creature and gain control of it until end of turn. That creature gains haste until end of turn. (It can attack and {T} this turn.)";
const RESISTANCE_REUNITED: &str = "Target creature gets +2/+2 until end of turn.\nEquipped creatures you control gain indestructible until end of turn. (Damage and effects that say \"destroy\" don't destroy them.)";
const CALL_TO_THE_KINDRED: &str = "Enchant creature\nAt the beginning of your upkeep, you may look at the top five cards of your library. If you do, you may put a creature card that shares a creature type with enchanted creature from among them onto the battlefield, then you put the rest of those cards on the bottom of your library in any order.";
const SCULPTING_STEEL: &str =
    "You may have this artifact enter as a copy of any artifact on the battlefield.";
const COPY_ENCHANTMENT: &str =
    "You may have this enchantment enter as a copy of any enchantment on the battlefield.";
const AMOEBOID_CHANGELING: &str = "Changeling (This card is every creature type.)\n{T}: Target creature gains all creature types until end of turn.\n{T}: Target creature loses all creature types until end of turn.";
const HEMLOCK_VIAL: &str = "When this artifact enters, you draw a card and you lose 1 life.\n{B}, {T}, Sacrifice this artifact: Each equipped creature and Equipment you control gains deathtouch until end of turn.";
const BLUDGEON_BRAWL: &str = "Each noncreature, non-Equipment artifact is an Equipment with equip {X} and \"Equipped creature gets +X/+0,\" where X is that artifact's mana value.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const GENJU_OF_THE_CEDARS: &str = "Enchant Forest\n{2}: Enchanted Forest becomes a 4/4 green Spirit creature until end of turn. It's still a land.\nWhen enchanted Forest is put into a graveyard, you may return this card from your graveyard to your hand.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";

fn free_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic: 0,
    }
}

fn pool(blue: usize, colorless: usize) -> Vec<ManaUnit> {
    let unit = |t| ManaUnit::new(t, ObjectId(0), false, vec![]);
    std::iter::repeat_n(unit(ManaType::Blue), blue)
        .chain(std::iter::repeat_n(unit(ManaType::Colorless), colorless))
        .collect()
}

fn aura_in_hand(sc: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    sc.add_spell_to_hand(player, name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(free_cost())
        .from_oracle_text_with_keywords(&["enchant"], text)
        .id()
}

fn aura_on_battlefield(
    sc: &mut GameScenario,
    player: PlayerId,
    name: &str,
    text: &str,
) -> ObjectId {
    sc.add_creature(player, name, 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], text)
        .id()
}

fn attach(runner: &mut GameRunner, attachment: ObjectId, host: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&attachment)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(host));
    let host_obj = runner.state_mut().objects.get_mut(&host).unwrap();
    if !host_obj.attachments.contains(&attachment) {
        host_obj.attachments.push(attachment);
    }
    runner.state_mut().layers_dirty.mark_full();
}

fn set_tapped(runner: &mut GameRunner, id: ObjectId, tapped: bool) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
}

fn ward_triggers_on_stack(state: &GameState, ward_holder: ObjectId) -> usize {
    state
        .stack
        .iter()
        .filter(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == ward_holder)
        })
        .count()
}

/// The index of `source`'s first activated ability whose effect matches `pick`.
fn ability_index(runner: &GameRunner, source: ObjectId, pick: fn(&Effect) -> bool) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|a| pick(&a.effect))
        .expect("the ability is present")
}

#[derive(Debug, Default)]
struct Drive {
    ward_after_cast: usize,
    /// Every distinct ward trigger the host put on the stack during the drive.
    ward_triggers: std::collections::HashSet<ObjectId>,
}

impl Drive {
    fn ward_triggers(&self) -> usize {
        self.ward_triggers.len()
    }
}

/// Cast the Aura spell at `host` through the shared cast driver, then resolve
/// everything, observing the host's ward triggers. Pays the first ward
/// trigger's cost and declines a second one (the live game had no mana left);
/// accepts every "you may". A trigger asking for a target is a failure here:
/// nothing on these boards should target after the Aura spell.
fn cast_aura_and_resolve(
    runner: &mut GameRunner,
    aura: ObjectId,
    host: ObjectId,
    mode: CastPaymentMode,
) -> Drive {
    let commit = runner
        .cast(aura)
        .payment_mode(mode)
        .target_object(host)
        .commit();
    let mut d = Drive {
        ward_after_cast: ward_triggers_on_stack(commit.state(), host),
        ..Drive::default()
    };
    drop(commit);
    for _ in 0..64 {
        d.ward_triggers.extend(runner.state().stack.iter().filter_map(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == host)
                .then_some(e.id)
        }));
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return d,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost {
                pay: d.ward_triggers() < 2,
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("prompt accepts");
    }
    panic!("the stack did not resolve");
}

/// P1 controls a Ward {2} creature; P0 casts `aura_text` at it with exactly
/// enough mana for ONE ward payment.
fn ward_host_case(aura_name: &str, aura_text: &str, mode: CastPaymentMode) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Patchwork Automaton", 1, 1)
        .with_keyword(Keyword::Ward(WardCost::Mana(ManaCost::generic(2))))
        .id();
    let aura = aura_in_hand(&mut sc, P0, aura_name, aura_text);
    // A second legal enchant target, so the Aura spell's target is a real choice.
    sc.add_creature(P0, "Grizzly Bears", 2, 2);
    sc.with_mana_pool(P0, pool(0, 2));
    let mut runner = sc.build();

    let d = cast_aura_and_resolve(&mut runner, aura, host, mode);
    let s = runner.state();

    // CR 702.21a + CR 115.1b: the Aura spell's one targeting triggers ward once.
    assert_eq!(
        d.ward_after_cast, 1,
        "reach ({aura_name}, {mode:?}): the Aura spell targeted the ward creature"
    );
    assert_eq!(
        s.objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach ({aura_name}, {mode:?}): ward was paid, so the Aura resolved and attached"
    );
    // CR 115.10a: "tap enchanted permanent/creature" has no "target", so the ETB
    // never makes the host become the target and ward asks exactly once.
    assert_eq!(
        d.ward_triggers(),
        1,
        "({aura_name}, {mode:?}) ward triggers exactly once"
    );
    assert!(
        s.objects[&host].tapped,
        "({aura_name}, {mode:?}) the ETB taps the enchanted permanent"
    );
}

#[test]
fn malfunction_ward_asks_once_and_etb_taps_host_auto_payment() {
    ward_host_case("Malfunction", MALFUNCTION, CastPaymentMode::Auto);
}

#[test]
fn malfunction_ward_asks_once_and_etb_taps_host_interactive_payment() {
    ward_host_case("Malfunction", MALFUNCTION, CastPaymentMode::Manual);
}

#[test]
fn claustrophobia_ward_asks_once_and_etb_taps_host() {
    ward_host_case("Claustrophobia", CLAUSTROPHOBIA, CastPaymentMode::Auto);
}

/// DealDamage sibling: "it deals 2 damage to enchanted creature" never targets.
#[test]
fn fatal_attraction_etb_damage_does_not_retrigger_ward() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Warded Brute", 4, 4)
        .with_keyword(Keyword::Ward(WardCost::Mana(ManaCost::generic(2))))
        .id();
    let aura = aura_in_hand(&mut sc, P0, "Fatal Attraction", FATAL_ATTRACTION);
    sc.add_creature(P0, "Grizzly Bears", 2, 2);
    sc.with_mana_pool(P0, pool(0, 2));
    let mut runner = sc.build();

    let d = cast_aura_and_resolve(&mut runner, aura, host, CastPaymentMode::Auto);
    let s = runner.state();
    assert_eq!(
        s.objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: Fatal Attraction resolved and attached"
    );
    assert_eq!(d.ward_triggers(), 1, "ward triggers exactly once");
    assert_eq!(
        s.objects[&host].damage_marked(Reader::Outside),
        2,
        "the ETB deals 2 damage to the enchanted creature"
    );
}

/// The "It" in "It deals damage to you equal to its power" names the host the
/// tap instruction acted on, so the chained damage follows the bound host.
#[test]
fn bind_the_monster_taps_host_and_host_deals_its_power_to_you() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P1, "Craw Wurm", 6, 4).id();
    let aura = aura_in_hand(&mut sc, P0, "Bind the Monster", BIND_THE_MONSTER);
    sc.add_creature(P0, "Grizzly Bears", 2, 2);
    let mut runner = sc.build();
    let life_before = runner.state().players[P0.0 as usize].life;

    let d = cast_aura_and_resolve(&mut runner, aura, host, CastPaymentMode::Auto);
    let s = runner.state();
    assert_eq!(d.ward_triggers(), 0, "reach: no ward on this board");
    assert_eq!(
        s.objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: Bind the Monster resolved and attached"
    );
    assert!(
        s.objects[&host].tapped,
        "the ETB taps the enchanted creature"
    );
    assert_eq!(
        s.players[P0.0 as usize].life,
        life_before - 6,
        "the enchanted creature deals damage equal to its power to Bind the Monster's controller"
    );
}

/// Puts the Aura `text` on the battlefield attached to a shrouded creature of
/// P0's (tapped), with `mana` floating, and activates the ability `pick`
/// selects. CR 115.10a: the host is not a target, so shroud can't stop it.
fn activate_on_shrouded_host(
    text: &str,
    mana: Vec<ManaUnit>,
    pick: fn(&Effect) -> bool,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P0, "Shrouded Bear", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let source = aura_on_battlefield(&mut sc, P0, "Test Aura", text);
    sc.with_mana_pool(P0, mana);
    let mut runner = sc.build();
    attach(&mut runner, source, host);
    let index = ability_index(&runner, source, pick);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 115.10a: an ability naming the host without 'target' can be activated");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the ability resolved"
    );
    (runner, source, host)
}

fn mana(kind: ManaType, n: usize) -> Vec<ManaUnit> {
    std::iter::repeat_n(ManaUnit::new(kind, ObjectId(0), false, vec![]), n).collect()
}

/// Bounce sibling: Sun Clasp, "{W}: Return enchanted creature to its owner's hand."
#[test]
fn sun_clasp_returns_its_shrouded_host() {
    let (runner, _, host) = activate_on_shrouded_host(SUN_CLASP, mana(ManaType::White, 1), |e| {
        matches!(e, Effect::Bounce { .. })
    });
    assert_eq!(runner.state().objects[&host].zone, Zone::Hand);
}

/// PhaseOut sibling: Vanishing, "{U}{U}: Enchanted creature phases out."
#[test]
fn vanishing_phases_out_its_shrouded_host() {
    let (runner, _, host) = activate_on_shrouded_host(VANISHING, mana(ManaType::Blue, 2), |e| {
        matches!(e, Effect::PhaseOut { .. })
    });
    assert!(
        !runner.state().objects[&host].is_phased_in(),
        "the host phased out"
    );
}

/// PutAtLibraryPosition sibling: Shattered Ego, "{3}{U}{U}: Put enchanted
/// creature into its owner's library third from the top."
#[test]
fn shattered_ego_puts_its_shrouded_host_into_the_library() {
    let mut pool = mana(ManaType::Blue, 2);
    pool.extend(mana(ManaType::Colorless, 3));
    let (runner, _, host) = activate_on_shrouded_host(SHATTERED_EGO, pool, |e| {
        matches!(e, Effect::PutAtLibraryPosition { .. })
    });
    assert_eq!(runner.state().objects[&host].zone, Zone::Library);
}

/// DoublePT sibling: Junk Jet, "{3}, Sacrifice another artifact: Double equipped
/// creature's power until end of turn."
#[test]
fn junk_jet_doubles_its_shrouded_equipped_creatures_power() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P0, "Shrouded Bear", 3, 3)
        .with_keyword(Keyword::Shroud)
        .id();
    let jet = sc
        .add_creature(P0, "Junk Jet", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(JUNK_JET)
        .id();
    let fodder = sc.add_creature(P0, "Spare Part", 0, 0).as_artifact().id();
    sc.with_mana_pool(P0, mana(ManaType::Colorless, 3));
    let mut runner = sc.build();
    attach(&mut runner, jet, host);
    let index = ability_index(&runner, jet, |e| matches!(e, Effect::DoublePT { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: jet,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 115.10a: 'double equipped creature's power' does not target");
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::PayCost { choices, .. } => {
                assert_eq!(
                    choices,
                    &vec![fodder],
                    "reach: the other artifact is the fodder"
                );
                GameAction::SelectCards {
                    cards: vec![fodder],
                }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("prompt accepts");
    }
    let s = runner.state();
    assert_eq!(
        s.objects[&fodder].zone,
        Zone::Graveyard,
        "reach: the artifact was sacrificed"
    );
    assert_eq!(
        s.objects[&host].power(Reader::Outside),
        Some(6),
        "the equipped creature's power doubled"
    );
}

/// CopyTokenOf sibling: Followed Footsteps, "At the beginning of your upkeep,
/// create a token that's a copy of enchanted creature." on a shrouded creature.
#[test]
fn followed_footsteps_copies_its_shrouded_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Shrouded Bear", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let aura = aura_on_battlefield(&mut sc, P0, "Followed Footsteps", FOLLOWED_FOOTSTEPS);
    sc.with_library_top(P0, &["Card A", "Card B"]);
    sc.with_library_top(P1, &["Card C", "Card D"]);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    // From P1's end step to P0's upkeep.
    {
        let state = runner.state_mut();
        state.phase = Phase::End;
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert_eq!(s.active_player, P0, "reach: it is P0's upkeep");
    let copies = s
        .battlefield
        .iter()
        .filter(|id| {
            let o = &s.objects[*id];
            o.is_token && o.name == "Shrouded Bear" && o.controller == P0
        })
        .count();
    assert_eq!(
        copies, 1,
        "P0 creates one token copy of the enchanted creature"
    );
}

/// Suspect sibling: Convenient Target, "When this Aura enters, suspect
/// enchanted creature." cast on an opponent's ward creature.
#[test]
fn convenient_target_suspects_ward_host_with_one_ward_trigger() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Patchwork Automaton", 1, 1)
        .with_keyword(Keyword::Ward(WardCost::Mana(ManaCost::generic(2))))
        .id();
    let aura = aura_in_hand(&mut sc, P0, "Convenient Target", CONVENIENT_TARGET);
    sc.add_creature(P0, "Grizzly Bears", 2, 2);
    sc.with_mana_pool(P0, pool(0, 2));
    let mut runner = sc.build();

    let d = cast_aura_and_resolve(&mut runner, aura, host, CastPaymentMode::Auto);
    let s = runner.state();
    assert_eq!(
        s.objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: Convenient Target resolved and attached"
    );
    assert_eq!(d.ward_triggers(), 1, "ward triggers exactly once");
    assert!(
        s.objects[&host].is_suspected,
        "the enchanted creature is suspected"
    );
}

/// Whether the board also has a P1 bystander wearing an unrelated Aura.
#[derive(Clone, Copy)]
enum Bystander {
    Absent,
    WearingAnotherAura,
}

/// Puts Claustrophobia onto the battlefield attached to `host` (as a resolved
/// Aura spell would) and leaves its ETB trigger waiting on the stack.
fn claustrophobia_etb_on_stack(
    bystander: Bystander,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    aura_etb_on_stack("Claustrophobia", CLAUSTROPHOBIA, 2, bystander)
}

/// Casts the Aura `text` at a P1 creature of power `host_power` and stops with
/// the Aura attached and its ETB trigger waiting on the stack.
fn aura_etb_on_stack(
    name: &str,
    text: &str,
    host_power: i32,
    bystander: Bystander,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P1, "Grizzly Bears", host_power, 2).id();
    let bystander = match bystander {
        Bystander::Absent => None,
        Bystander::WearingAnotherAura => Some(sc.add_creature(P1, "Bystander", 2, 2).id()),
    };
    let aura = aura_in_hand(&mut sc, P0, name, text);
    let other_aura =
        bystander.map(|_| aura_on_battlefield(&mut sc, P1, "Rancor Dummy", "Enchant creature"));
    let mut runner = sc.build();
    if let (Some(other), Some(bystander)) = (other_aura, bystander) {
        attach(&mut runner, other, bystander);
    }
    runner.cast(aura).target_object(host).commit();
    // Resolve the Aura spell only; its ETB trigger goes on the stack.
    runner.act(GameAction::PassPriority).expect("pass");
    for _ in 0..8 {
        if runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: {name}'s ETB trigger is on the stack"
    );
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: {name} is attached to the host"
    );
    (runner, aura, host, bystander)
}

/// Exile `id` and return it to the battlefield: a new object (CR 400.7).
fn blink(runner: &mut GameRunner, id: ObjectId) {
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), id, Zone::Exile, &mut events);
    engine::game::zones::move_to_zone(runner.state_mut(), id, Zone::Battlefield, &mut events);
}

/// Review probe P2 (CR 400.7): Claustrophobia's ETB is pending on P1's creature
/// and P1 blinks the creature (Cloudshift). The returned creature is a new
/// object, not the enchanted creature, so it stays untapped.
#[test]
fn host_blinked_before_etb_resolves_returned_creature_stays_untapped() {
    let (mut runner, aura, host, _) = claustrophobia_etb_on_stack(Bystander::Absent);
    let incarnation_before = runner.state().objects[&host].incarnation;
    blink(&mut runner, host);
    assert_ne!(
        runner.state().objects[&host].incarnation,
        incarnation_before,
        "reach: the creature returned as a new object"
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the pending ability resolved"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution returned to priority"
    );
    let s = runner.state();
    assert_eq!(
        s.objects[&host].zone,
        Zone::Battlefield,
        "reach: it returned"
    );
    assert_ne!(
        s.objects[&aura].zone,
        Zone::Battlefield,
        "reach: CR 303.4c put the unattached Aura into the graveyard"
    );
    assert!(
        !s.objects[&host].tapped,
        "the returned creature is a new object, not the enchanted creature"
    );
}

/// Review probe P3, disclosed limit (fail closed): Bind the Monster's ETB is
/// pending on P1's 6-power creature and P1 returns that creature to hand
/// (Unsummon). The Aura, now unattached, goes to the graveyard, so there is no
/// provable host: nothing is tapped and no damage is dealt (base: the same —
/// the targeted ETB lost its only target).
#[test]
fn bind_the_monster_host_bounced_deals_nothing() {
    let (mut runner, aura, host, _) =
        aura_etb_on_stack("Bind the Monster", BIND_THE_MONSTER, 6, Bystander::Absent);
    let life_before = runner.state().players[P0.0 as usize].life;
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Hand, &mut events);
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the pending ability resolved"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution returned to priority"
    );
    let s = runner.state();
    assert_eq!(s.objects[&host].zone, Zone::Hand, "reach: the host left");
    assert_ne!(
        s.objects[&aura].zone,
        Zone::Battlefield,
        "reach: the Aura left too"
    );
    assert!(
        !s.battlefield.iter().any(|id| s.objects[id].tapped),
        "nothing on the battlefield is tapped"
    );
    assert_eq!(
        s.players[P0.0 as usize].life, life_before,
        "no provable host, so no damage"
    );
}

/// Review probe P1 (CR 400.7 + CR 608.2h): Pemmin's Aura on A, "{U}: Untap
/// enchanted creature" activated; in response the Aura is flickered and returns
/// attached to B. The ability's source is the Aura as it was, so its enchanted
/// creature is A: A untaps and B stays tapped.
#[test]
fn pemmins_aura_flickered_onto_another_creature_untaps_its_original_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let a = sc.add_creature(P0, "Craw Wurm A", 6, 4).id();
    let b = sc.add_creature(P0, "Craw Wurm B", 6, 4).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Pemmin's Aura", PEMMINS_AURA);
    sc.with_mana_pool(P0, pool(1, 0));
    let mut runner = sc.build();
    attach(&mut runner, aura, a);
    set_tapped(&mut runner, a, true);
    set_tapped(&mut runner, b, true);
    let index = ability_index(&runner, aura, |e| matches!(e, Effect::SetTapState { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: aura,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the untap ability is activated");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the ability is on the stack"
    );
    // Flicker of Fate on the Aura: it returns as a new object, attached to B.
    blink(&mut runner, aura);
    runner
        .state_mut()
        .objects
        .get_mut(&a)
        .unwrap()
        .attachments
        .retain(|id| *id != aura);
    attach(&mut runner, aura, b);
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert_eq!(
        s.objects[&aura].attached_to,
        Some(AttachTarget::Object(b)),
        "reach: the returned Aura enchants B"
    );
    assert!(
        !s.objects[&a].tapped,
        "A, the Aura's host as the ability saw it, untaps"
    );
    assert!(s.objects[&b].tapped, "B stays tapped");
}

/// Disclosed limit (fail closed): Penumbra Umbra, "When Penumbra Umbra is put
/// into a graveyard from the battlefield, create a token that's a copy of
/// enchanted creature, except the token is black." — the creature was exiled
/// first, so the Aura was attached to nothing as it left and there is no
/// provable host to copy (base: no token either).
#[test]
fn penumbra_umbra_with_its_host_exiled_copies_nothing() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Exiled Beast", 4, 4).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Penumbra Umbra", PENUMBRA_UMBRA);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Exile, &mut events);
    // CR 303.4c: the now-unattached Aura goes to the graveyard; its trigger fires.
    engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);
    engine::game::triggers::process_triggers(runner.state_mut(), &events);
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: Penumbra Umbra's put-into-a-graveyard trigger went on the stack"
    );
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert!(s.stack.is_empty(), "reach: the trigger resolved");
    assert_eq!(
        s.objects[&aura].zone,
        Zone::Graveyard,
        "reach: the Aura was put into the graveyard"
    );
    let copies = s
        .battlefield
        .iter()
        .filter(|id| s.objects[id].is_token)
        .count();
    assert_eq!(copies, 0, "no token is created");
}

/// Activate `source`'s ability matching `pick`, whose cost moves `source` to
/// `zone`, and leave the ability waiting on the stack.
fn activate_moving_source(
    runner: &mut GameRunner,
    source: ObjectId,
    pick: fn(&Effect) -> bool,
    zone: Zone,
) {
    let index = ability_index(runner, source, pick);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability is activated");
    for _ in 0..4 {
        let WaitingFor::PayCost { choices, .. } = runner.state().waiting_for.clone() else {
            break;
        };
        runner
            .act(GameAction::SelectCards { cards: choices })
            .expect("the cost is paid");
    }
    assert_eq!(
        runner.state().objects[&source].zone,
        zone,
        "reach: the cost moved the source"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the ability is on the stack"
    );
}

/// Resolve everything on the stack without a further choice.
fn resolve_stack(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        stack_settled(runner),
        "reach: the stack resolved, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 113.7a + CR 602.2a + CR 608.2h: Stamina, "Sacrifice this Aura: Regenerate
/// enchanted creature." The ability's source is the Aura as it was announced, so
/// its departure record names the creature it was attached to.
#[test]
fn stamina_sacrificed_as_cost_regenerates_its_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bystander = sc.add_creature(P0, "Hill Giant", 3, 3).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Stamina", STAMINA);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    activate_moving_source(
        &mut runner,
        aura,
        |e| matches!(e, Effect::Regenerate { .. }),
        Zone::Graveyard,
    );
    resolve_stack(&mut runner);
    assert!(
        has_regeneration_shield(&runner, host),
        "the creature Stamina was attached to gets a shield"
    );
    assert!(
        !has_regeneration_shield(&runner, bystander),
        "no other creature does"
    );
}

/// Equips Cloak of the Philosopher to `bears` through its Equip ability.
fn equip(runner: &mut GameRunner, cloak: ObjectId, bears: ObjectId) {
    let index = ability_index(runner, cloak, |e| matches!(e, Effect::Attach { .. }));
    runner.activate(cloak, index).target_object(bears).resolve();
    assert_eq!(
        runner.state().objects[&cloak].attached_to,
        Some(AttachTarget::Object(bears)),
        "reach: Cloak is equipped to the creature"
    );
}

/// What happened to the equipped creature before the Cloak's ability is
/// activated.
#[derive(Clone, Copy)]
enum CloakHistory {
    EquippedOnce,
    /// Earlier in the turn the creature was blinked (a new object) and the
    /// Cloak re-equipped to it.
    BlinkedThenReequipped,
    /// As `BlinkedThenReequipped`, then the creature transformed (CR 613.7g: a
    /// new timestamp; still the same object, still equipped).
    BlinkedReequippedThenTransformed,
}

/// Review probe F2 (CR 400.7 + CR 608.2h): Cloak of the Philosopher's "{2}:
/// Untap equipped creature." is activated, and the Cloak is destroyed in
/// response. The Cloak's departure says what it was attached to, and that
/// creature hasn't moved since, so it untaps — including when an earlier blink
/// made it a new object the Cloak was then re-equipped to (base: nothing).
fn cloak_destroyed_in_response(history: CloakHistory) -> bool {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let cloak = sc
        .add_creature(P0, "Cloak of the Philosopher", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(CLOAK_OF_THE_PHILOSOPHER)
        .id();
    sc.with_mana_pool(P0, pool(0, 6));
    let mut runner = sc.build();
    equip(&mut runner, cloak, bears);
    match history {
        CloakHistory::EquippedOnce => {}
        CloakHistory::BlinkedThenReequipped | CloakHistory::BlinkedReequippedThenTransformed => {
            blink(&mut runner, bears);
            let mut events = Vec::new();
            engine::game::sba::check_state_based_actions(runner.state_mut(), &mut events);
            equip(&mut runner, cloak, bears);
        }
    }
    if let CloakHistory::BlinkedReequippedThenTransformed = history {
        let timestamp_before = runner.state().objects[&bears].timestamp;
        let obj = runner.state_mut().objects.get_mut(&bears).unwrap();
        let mut back = engine::game::printed_cards::snapshot_object_face(obj);
        back.name = "Insectile Aberration".to_string();
        obj.back_face = Some(back);
        let mut events = Vec::new();
        engine::game::transform::transform_permanent(runner.state_mut(), bears, &mut events)
            .expect("the creature transforms");
        let s = runner.state();
        assert_eq!(s.objects[&bears].name, "Insectile Aberration", "reach");
        assert!(
            s.objects[&bears].timestamp > timestamp_before,
            "reach: CR 613.7g, transforming gave the creature a new timestamp"
        );
        assert_eq!(
            s.objects[&cloak].attached_to,
            Some(AttachTarget::Object(bears)),
            "reach: the Cloak is still attached"
        );
    }
    set_tapped(&mut runner, bears, true);
    let index = ability_index(&runner, cloak, |e| matches!(e, Effect::SetTapState { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: cloak,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the untap ability is activated");
    // Disenchant on the Cloak, in response.
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), cloak, Zone::Graveyard, &mut events);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the ability is still on the stack"
    );
    runner.advance_until_stack_empty();
    !runner.state().objects[&bears].tapped
}

#[test]
fn cloak_destroyed_in_response_still_untaps_its_equipped_creature() {
    assert!(cloak_destroyed_in_response(CloakHistory::EquippedOnce));
}

#[test]
fn cloak_reequipped_after_a_blink_then_destroyed_untaps_the_returned_creature() {
    assert!(cloak_destroyed_in_response(
        CloakHistory::BlinkedThenReequipped
    ));
}

/// Review probe N1: a re-attached host that then transformed is still provably
/// the equipped creature — the attachment edge, not a timestamp, is the proof.
#[test]
fn cloak_reequipped_host_transformed_then_cloak_destroyed_untaps_it() {
    assert!(cloak_destroyed_in_response(
        CloakHistory::BlinkedReequippedThenTransformed
    ));
}

/// CR 608.2h (PutCounter on the host): Ephara's Enlightenment, "When this Aura
/// enters, put a +1/+1 counter on enchanted creature." The Aura is returned to
/// hand in response; its departure record says what it was attached to, and
/// that creature never moved, so it gets the counter.
#[test]
fn ephara_s_enlightenment_bounced_in_response_still_counters_its_host() {
    let (mut runner, aura, host, _) = aura_etb_on_stack(
        "Ephara's Enlightenment",
        EPHARAS_ENLIGHTENMENT,
        2,
        Bystander::Absent,
    );
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), aura, Zone::Hand, &mut events);
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert_eq!(s.objects[&aura].zone, Zone::Hand, "reach: the Aura left");
    assert_eq!(
        s.objects[&host]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        1,
        "the creature the Aura was attached to gets the counter"
    );
}

/// When the host moved, relative to the source's departure.
#[derive(Clone, Copy)]
enum HostBlink {
    BeforeTheAuraLeft,
    AfterTheAuraLeft,
}

/// Negative controls for the departed-source admission: Last Voyage of the
/// _____'s leaves-the-battlefield trigger, with the host blinked before or after
/// the Aura left. Either way the returned creature is a new object the Aura was
/// never attached to, so nothing is sacrificed.
fn last_voyage_with_host_blinked(blink_at: HostBlink) -> (GameRunner, ObjectId) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Last Voyage of the _____", LAST_VOYAGE);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    let mut events = Vec::new();
    if let HostBlink::BeforeTheAuraLeft = blink_at {
        blink(&mut runner, host);
    }
    engine::game::zones::move_to_zone(runner.state_mut(), aura, Zone::Graveyard, &mut events);
    engine::game::triggers::process_triggers(runner.state_mut(), &events);
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: the leaves-the-battlefield trigger went on the stack"
    );
    if let HostBlink::AfterTheAuraLeft = blink_at {
        blink(&mut runner, host);
    }
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the trigger resolved"
    );
    (runner, host)
}

#[test]
fn last_voyage_host_blinked_before_the_aura_left_sacrifices_nothing() {
    let (runner, host) = last_voyage_with_host_blinked(HostBlink::BeforeTheAuraLeft);
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
}

#[test]
fn last_voyage_host_blinked_after_the_aura_left_sacrifices_nothing() {
    let (runner, host) = last_voyage_with_host_blinked(HostBlink::AfterTheAuraLeft);
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
}

/// What happens to the enchanted creature once Choking Restraints is sacrificed.
#[derive(Clone, Copy)]
enum RestraintsHost {
    Stays,
    BlinkedInResponse,
}

/// Choking Restraints, "{3}{W}{W}, Sacrifice this Aura: Exile enchanted
/// creature." activated on P1's creature. Returns that creature's zone after
/// resolution.
fn choking_restraints_exiles(fate: RestraintsHost) -> Zone {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Choking Restraints", CHOKING_RESTRAINTS);
    sc.with_mana_pool(P0, mana(ManaType::White, 5));
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    activate_moving_source(
        &mut runner,
        aura,
        |e| matches!(e, Effect::ChangeZone { .. }),
        Zone::Graveyard,
    );
    match fate {
        RestraintsHost::Stays => {}
        RestraintsHost::BlinkedInResponse => blink(&mut runner, host),
    }
    resolve_stack(&mut runner);
    runner.state().objects[&host].zone
}

/// CR 113.7a + CR 608.2h: the sacrificed Aura's departure record names its host.
#[test]
fn choking_restraints_sacrificed_as_cost_exiles_its_host() {
    assert_eq!(
        choking_restraints_exiles(RestraintsHost::Stays),
        Zone::Exile
    );
}

/// CR 400.7: a creature blinked after the cost was paid is a new object that
/// Choking Restraints was never attached to.
#[test]
fn choking_restraints_host_blinked_in_response_stays() {
    assert_eq!(
        choking_restraints_exiles(RestraintsHost::BlinkedInResponse),
        Zone::Battlefield
    );
}

/// CR 113.7a + CR 608.2h: Krasis Incubation, "{1}{G}{U}, Return this Aura to its
/// owner's hand: Put two +1/+1 counters on enchanted creature." The departure
/// record serves a return to hand as it does a sacrifice.
#[test]
fn krasis_incubation_returned_as_cost_counters_its_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Krasis Incubation", KRASIS_INCUBATION);
    let floating = [ManaType::Colorless, ManaType::Green, ManaType::Blue];
    sc.with_mana_pool(
        P0,
        floating
            .into_iter()
            .flat_map(|kind| mana(kind, 1))
            .collect(),
    );
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    activate_moving_source(
        &mut runner,
        aura,
        |e| matches!(e, Effect::PutCounter { .. }),
        Zone::Hand,
    );
    resolve_stack(&mut runner);
    assert_eq!(
        counter_count(runner.state(), host, &CounterType::Plus1Plus1),
        2,
        "the creature Krasis Incubation was attached to gets both counters"
    );
}

/// Whether the Helm was attached to anything as it left.
#[derive(Clone, Copy)]
enum HelmFate {
    StaysUnattached,
    DestroyedUnattached,
}

/// Review probe N2: Helm of the Host's beginning-of-combat trigger is pending;
/// the equipped creature is blinked (the Helm is now unattached). An explicit
/// "attached to nothing" is final: no earlier host is read, so no token is
/// created, whether the Helm then stays on the battlefield or is destroyed.
fn helm_of_the_host_with_its_host_blinked(fate: HelmFate) -> GameRunner {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let helm = sc
        .add_creature(P0, "Helm of the Host", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(HELM_OF_THE_HOST)
        .id();
    let mut runner = sc.build();
    attach(&mut runner, helm, bears);
    runner.advance_to_phase(Phase::BeginCombat);
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == helm)
        }),
        "reach: the Helm's combat trigger is on the stack"
    );
    blink(&mut runner, bears);
    assert_eq!(
        runner.state().objects[&helm].attached_to,
        None,
        "reach: the Helm is unattached"
    );
    if let HelmFate::DestroyedUnattached = fate {
        let mut events = Vec::new();
        engine::game::zones::move_to_zone(runner.state_mut(), helm, Zone::Graveyard, &mut events);
        assert!(
            runner
                .state()
                .zone_changes_this_turn
                .iter()
                .rev()
                .find(|record| record.object_id == helm)
                .is_some_and(|record| record.attached_to.is_none()),
            "reach: the Helm's departure records no attachment"
        );
    }
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the pending ability resolved"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution returned to priority"
    );
    runner
}

#[test]
fn helm_of_the_host_destroyed_unattached_copies_nothing() {
    let runner = helm_of_the_host_with_its_host_blinked(HelmFate::DestroyedUnattached);
    let s = runner.state();
    assert!(
        !s.battlefield.iter().any(|id| s.objects[id].is_token),
        "no token is created"
    );
}

#[test]
fn helm_of_the_host_left_unattached_copies_nothing() {
    let runner = helm_of_the_host_with_its_host_blinked(HelmFate::StaysUnattached);
    let s = runner.state();
    assert!(
        !s.battlefield.iter().any(|id| s.objects[id].is_token),
        "no token is created"
    );
}

/// Review probe F3, disclosed limit (fail closed): Bind the Monster's ETB is
/// pending on P1's 2/2 grown to 5/5 with three +1/+1 counters, and P1 blinks the
/// creature (a new 2/2). The Aura, now unattached, has no provable host:
/// nothing is tapped and no damage is dealt — in particular the returned 2/2 is
/// never read as "it" (base: the same; the targeted ETB lost its target).
#[test]
fn bind_the_monster_host_blinked_deals_nothing() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    sc.with_counter(host, CounterType::Plus1Plus1, 3);
    let aura = aura_in_hand(&mut sc, P0, "Bind the Monster", BIND_THE_MONSTER);
    let mut runner = sc.build();
    runner.cast(aura).target_object(host).commit();
    runner.act(GameAction::PassPriority).expect("pass");
    for _ in 0..8 {
        if runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: the ETB trigger is on the stack"
    );
    assert_eq!(
        runner.state().objects[&host].power(Reader::Outside),
        Some(5),
        "reach: the host is 5/5 as the trigger waits"
    );
    let life_before = runner.state().players[P0.0 as usize].life;
    blink(&mut runner, host);
    let mut events = Vec::new();
    while !runner.state().stack.is_empty() {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("priority passes")
                .events,
        );
    }
    let s = runner.state();
    assert_eq!(
        s.objects[&host].power(Reader::Outside),
        Some(2),
        "reach: the returned creature is a new 2/2"
    );
    assert!(
        !s.objects[&host].tapped,
        "the returned creature is not tapped"
    );
    assert_eq!(
        s.players[P0.0 as usize].life, life_before,
        "no provable host, so neither the departed nor the returned creature deals damage"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::DamageDealt { .. })),
        "no damage event at all"
    );
}

/// HOSTILE: the Aura leaves the battlefield while its ETB is on the stack. The
/// instruction uses the Aura's last known information (CR 608.2h), so the
/// creature it was attached to is still tapped.
#[test]
fn aura_bounced_in_response_still_taps_its_last_known_host() {
    let (mut runner, aura, host, _) = claustrophobia_etb_on_stack(Bystander::Absent);
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), aura, Zone::Hand, &mut events);
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert_eq!(
        s.objects[&aura].zone,
        Zone::Hand,
        "reach: the Aura left the battlefield"
    );
    assert!(
        s.objects[&host].tapped,
        "CR 608.2h: 'enchanted creature' is the creature the Aura was last attached to"
    );
}

/// HOSTILE: the host leaves the battlefield while the ETB is on the stack, and
/// another creature on that side has an unrelated Aura attached. The ETB taps
/// nothing; in particular it never re-resolves "enchanted creature" to some
/// other creature that happens to wear an Aura.
#[test]
fn host_gone_before_etb_resolves_taps_nothing() {
    let (mut runner, aura, host, bystander) =
        claustrophobia_etb_on_stack(Bystander::WearingAnotherAura);
    let bystander = bystander.expect("bystander staged");
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Hand, &mut events);
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the pending ability resolved"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution returned to priority"
    );
    let s = runner.state();
    assert_eq!(
        s.objects[&host].zone,
        Zone::Hand,
        "reach: the host left the battlefield"
    );
    assert!(
        !s.objects[&host].tapped,
        "the departed host is not tapped in its new zone"
    );
    assert!(
        !s.objects[&bystander].tapped,
        "an unrelated enchanted creature is not 'enchanted creature' for Claustrophobia"
    );
    assert_ne!(
        s.objects[&aura].zone,
        Zone::Battlefield,
        "reach: CR 303.4c put the now-unattached Aura into the graveyard"
    );
}

/// Activated sibling: "{U}: Untap enchanted creature." works on a host with
/// shroud — Pemmin's Aura's own third ability grants exactly that.
#[test]
fn pemmins_aura_untaps_a_shrouded_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P0, "Shrouded Bear", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let aura = aura_on_battlefield(&mut sc, P0, "Pemmin's Aura", PEMMINS_AURA);
    sc.with_mana_pool(P0, pool(1, 0));
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    set_tapped(&mut runner, host, true);

    let index = ability_index(&runner, aura, |e| matches!(e, Effect::SetTapState { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: aura,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 115.10a: 'untap enchanted creature' does not target, so shroud cannot stop it");
    runner.advance_until_stack_empty();
    assert!(
        !runner.state().objects[&host].tapped,
        "the shrouded enchanted creature is untapped"
    );
}

/// Whether the source starts attached to the board's host.
#[derive(Clone, Copy)]
enum AttachmentStart {
    AttachedToHost,
    Unattached,
}

fn cloak_board(start: AttachmentStart) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P0, "Shrouded Bear", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let other = sc.add_creature(P0, "Equipped Elsewhere", 2, 2).id();
    let cloak = sc
        .add_creature(P0, "Cloak of the Philosopher", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(CLOAK_OF_THE_PHILOSOPHER)
        .id();
    let other_equipment = sc
        .add_creature(P0, "Other Blade", 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text("Equipped creature gets +1/+1.\nEquip {1}")
        .id();
    sc.with_mana_pool(P0, pool(0, 2));
    let mut runner = sc.build();
    match start {
        AttachmentStart::AttachedToHost => attach(&mut runner, cloak, host),
        AttachmentStart::Unattached => {}
    }
    attach(&mut runner, other_equipment, other);
    set_tapped(&mut runner, host, true);
    set_tapped(&mut runner, other, true);
    (runner, cloak, host, other)
}

/// Equipment sibling: "{2}: Untap equipped creature." on a shrouded host.
#[test]
fn cloak_of_the_philosopher_untaps_a_shrouded_equipped_creature() {
    let (mut runner, cloak, host, other) = cloak_board(AttachmentStart::AttachedToHost);
    let index = ability_index(&runner, cloak, |e| matches!(e, Effect::SetTapState { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: cloak,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 115.10a: 'untap equipped creature' does not target");
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert!(
        !s.objects[&host].tapped,
        "the equipped creature is untapped"
    );
    assert!(
        s.objects[&other].tapped,
        "a creature equipped by a different Equipment is untouched"
    );
}

/// CR 301.5c + CR 301.5f: an unattached Equipment has no equipped creature, so
/// the ability resolves and untaps nothing (it never falls back to "some
/// creature with an Equipment attached").
#[test]
fn unattached_cloak_untaps_nothing() {
    let (mut runner, cloak, host, other) = cloak_board(AttachmentStart::Unattached);
    let index = ability_index(&runner, cloak, |e| matches!(e, Effect::SetTapState { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: cloak,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability names no target, so it can be activated");
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert!(s.stack.is_empty(), "reach: the ability resolved");
    assert!(
        s.objects[&host].tapped,
        "no creature is equipped by the Cloak"
    );
    assert!(
        s.objects[&other].tapped,
        "another Equipment's creature is untouched"
    );
}

/// LKI sibling (Destroy): "When this Aura leaves the battlefield, destroy
/// enchanted creature." — the Aura is already gone when the trigger resolves.
#[test]
fn parallax_dementia_leaves_trigger_destroys_last_known_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Shrouded Bear", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let aura = aura_on_battlefield(&mut sc, P0, "Parallax Dementia", PARALLAX_DEMENTIA_LEAVES);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), aura, Zone::Graveyard, &mut events);
    engine::game::triggers::process_triggers(runner.state_mut(), &events);
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: the leaves-the-battlefield trigger went on the stack"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Graveyard,
        "CR 608.2h + CR 115.10a: the shrouded creature the Aura was attached to is destroyed"
    );
}

fn has_regeneration_shield(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .replacement_definitions
        .iter_unchecked()
        .any(|r| r.description.as_deref() == Some("Regenerate"))
}

/// Nurturing Licid's "{G}: Regenerate enchanted creature." in each of its forms.
/// As an Aura it shields the creature it is attached to. As a creature it is
/// attached to nothing, so there is no enchanted creature: the ability must not
/// fall back to "every creature that has some Aura attached".
fn nurturing_licid_case(start: AttachmentStart) -> (bool, bool) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Licid Host", 2, 2).id();
    let bystander = sc.add_creature(P1, "Enchanted Bystander", 2, 2).id();
    let other_aura = aura_on_battlefield(&mut sc, P1, "Unrelated Aura", "Enchant creature");
    let licid = sc
        .add_creature_from_oracle(P0, "Nurturing Licid", 1, 1, NURTURING_LICID)
        .id();
    sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])],
    );
    let mut runner = sc.build();
    attach(&mut runner, other_aura, bystander);
    if let AttachmentStart::AttachedToHost = start {
        // The state its first ability leaves it in: an Aura enchantment, not a
        // creature (written to the base types so the layer pass keeps it).
        let obj = runner.state_mut().objects.get_mut(&licid).unwrap();
        obj.card_types
            .core_types
            .retain(|t| *t != engine::types::card_type::CoreType::Creature);
        obj.card_types
            .core_types
            .push(engine::types::card_type::CoreType::Enchantment);
        obj.card_types.subtypes = vec!["Aura".to_string()];
        obj.base_card_types = obj.card_types.clone();
        attach(&mut runner, licid, host);
    }
    let index = ability_index(&runner, licid, |e| matches!(e, Effect::Regenerate { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: licid,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("'regenerate enchanted creature' names no target, so it can be activated");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the ability resolved"
    );
    (
        has_regeneration_shield(&runner, host),
        has_regeneration_shield(&runner, bystander),
    )
}

#[test]
fn nurturing_licid_as_aura_regenerates_its_host() {
    let (host, bystander) = nurturing_licid_case(AttachmentStart::AttachedToHost);
    assert!(
        host,
        "the creature the Licid enchants gets the regeneration shield"
    );
    assert!(
        !bystander,
        "a creature wearing a different Aura gets nothing"
    );
}

#[test]
fn nurturing_licid_as_creature_regenerates_nothing() {
    let (host, bystander) = nurturing_licid_case(AttachmentStart::Unattached);
    assert!(!host, "reach: the Licid enchants nothing");
    assert!(
        !bystander,
        "CR 303.4b: an unattached Licid has no enchanted creature, so a creature wearing an \
         unrelated Aura is not regenerated"
    );
}

/// RemoveFromCombat sibling with a controller anaphor: Observed Stasis (Flash),
/// "When this Aura enters, remove enchanted creature from combat. Then draw a
/// card for each tapped creature its controller controls." — flashed in on an
/// attacking ward creature. The Aura's own "loses all abilities" strips ward
/// before its ETB goes on the stack, so this pins the bound host (removed from
/// combat) and the "its controller" count rather than the ward count.
#[test]
fn observed_stasis_removes_attacking_host_from_combat_and_counts_its_controller() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Patchwork Automaton", 1, 1)
        .with_keyword(Keyword::Ward(WardCost::Mana(ManaCost::generic(2))))
        .id();
    sc.add_creature(P1, "Second Creature", 2, 2);
    let aura = aura_in_hand(&mut sc, P0, "Observed Stasis", OBSERVED_STASIS);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    let mut runner = sc.build();
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(host, AttackTarget::Player(P0))])
        .expect("P1 attacks with the ward creature");
    let attacking = |runner: &GameRunner| {
        runner
            .state()
            .combat
            .as_ref()
            .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == host))
    };
    assert!(attacking(&runner), "reach: the host is attacking");
    assert!(
        runner.state().objects[&host].tapped,
        "reach: attacking tapped it"
    );
    while runner.state().priority_player != P0 {
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes priority");
    }
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    // CR 500.5: the pool emptied as the steps changed; float ward's {2} now.
    for unit in pool(0, 2) {
        let _ = runner.state_mut().add_mana_to_pool(P0, unit);
    }

    let d = cast_aura_and_resolve(&mut runner, aura, host, CastPaymentMode::Auto);
    let s = runner.state();
    assert_eq!(
        s.objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: Observed Stasis resolved and attached"
    );
    assert_eq!(
        d.ward_triggers(),
        1,
        "ward triggers once, for the Aura spell"
    );
    assert!(
        !attacking(&runner),
        "the enchanted creature is removed from combat"
    );
    // The Aura left the hand (-1); one tapped creature under P1 draws one (+1).
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before,
        "one card is drawn for the one tapped creature the host's controller controls"
    );
}

/// Disclosed limit (fail closed): Observed Stasis's ETB is pending on a
/// creature P1 controls but P0 owns, and the creature is blinked, returning as
/// a new object under its owner's control. The Aura, now unattached, has no
/// provable host, so nothing is removed from combat and "its controller" names
/// no one: P0 draws nothing — neither for P1's tapped creatures nor for the
/// returned creature's new controller's (base: the same).
#[test]
fn observed_stasis_host_blinked_draws_nothing() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P0, "Borrowed Bears", 2, 2)
        .controlled_by(P1)
        .id();
    let tapped = [
        sc.add_creature(P1, "Tapped One", 1, 1).id(),
        sc.add_creature(P1, "Tapped Two", 1, 1).id(),
        sc.add_creature(P0, "Tapped Mine", 1, 1).id(),
    ];
    let aura = aura_in_hand(&mut sc, P0, "Observed Stasis", OBSERVED_STASIS);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    let mut runner = sc.build();
    for id in tapped {
        set_tapped(&mut runner, id, true);
    }
    runner.cast(aura).target_object(host).commit();
    runner.act(GameAction::PassPriority).expect("pass");
    for _ in 0..8 {
        if runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: the ETB trigger is on the stack"
    );
    let hand_before = runner.state().players[P0.0 as usize].hand.len();
    blink(&mut runner, host);
    assert_eq!(
        runner.state().objects[&host].controller,
        P0,
        "reach: the returned creature is a new object under its owner's control"
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "reach: the pending ability resolved"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: resolution returned to priority"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        hand_before,
        "no provable host, so no card is drawn"
    );
}

/// Sacrifice sibling (LKI): Last Voyage of the _____, "When this Aura leaves the
/// battlefield, sacrifice enchanted creature." Regression guard: `Sacrifice`
/// never announced a slot for this shape, so it pins that the resolution-time
/// binding keeps reading the departed Aura's last known host.
#[test]
fn last_voyage_leaves_trigger_sacrifices_last_known_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P0, "Shrouded Bear", 2, 2)
        .with_keyword(Keyword::Shroud)
        .id();
    let aura = aura_on_battlefield(&mut sc, P0, "Last Voyage of the _____", LAST_VOYAGE);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), aura, Zone::Graveyard, &mut events);
    engine::game::triggers::process_triggers(runner.state_mut(), &events);
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }),
        "reach: the leaves-the-battlefield trigger went on the stack"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&host].zone,
        Zone::Graveyard,
        "CR 608.2h: the creature the Aura was attached to is sacrificed"
    );
}

/// SYNTHETIC (fail-closed guard): a non-Aura source that is attached to nothing
/// names no enchanted creature, so "Enchanted creature phases out" affects
/// nothing. PhaseOut's resolver falls back to a filter scan when it has no
/// targets; without the no-host skip it would phase out an unrelated creature
/// that happens to wear an Aura.
#[test]
fn hostless_phase_out_affects_no_unrelated_enchanted_creature() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let source = sc
        .add_creature_from_oracle(
            P0,
            "Unattached Phaser",
            1,
            1,
            "{U}{U}: Enchanted creature phases out.",
        )
        .id();
    let bystander = sc.add_creature(P1, "Enchanted Bystander", 2, 2).id();
    let other_aura = aura_on_battlefield(&mut sc, P1, "Unrelated Aura", "Enchant creature");
    sc.with_mana_pool(P0, mana(ManaType::Blue, 2));
    let mut runner = sc.build();
    attach(&mut runner, other_aura, bystander);
    let index = ability_index(&runner, source, |e| matches!(e, Effect::PhaseOut { .. }));
    assert_eq!(
        runner.state().objects[&source].abilities[index].target_choice_timing,
        TargetChoiceTiming::Resolution,
        "reach: the host reference is resolution-timed"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability names no target, so it can be activated");
    runner.advance_until_stack_empty();
    let s = runner.state();
    assert!(s.stack.is_empty(), "reach: the ability resolved");
    assert!(
        s.objects[&bystander].is_phased_in(),
        "a creature wearing an unrelated Aura is not the source's enchanted creature"
    );
}

/// SHAPE (building block): the literal word "target" is the only thing that
/// makes an Aura's own instruction stack-targeted (CR 115.10a).
#[test]
fn host_reference_is_resolution_timed_and_literal_target_stays_stack() {
    let mut sc = GameScenario::new();
    let described = aura_on_battlefield(
        &mut sc,
        P0,
        "Described",
        "Enchant creature\n{1}: Tap enchanted creature.",
    );
    let targeted = aura_on_battlefield(
        &mut sc,
        P0,
        "Targeted",
        "Enchant creature\n{1}: Tap target creature.",
    );
    let runner = sc.build();
    let timing = |id: ObjectId| runner.state().objects[&id].abilities[0].target_choice_timing;
    assert_eq!(timing(described), TargetChoiceTiming::Resolution);
    assert_eq!(timing(targeted), TargetChoiceTiming::Stack);
}

/// The kind of permanent a host-referring source is.
#[derive(Clone, Copy)]
enum SourceKind {
    Aura,
    Equipment,
}

fn source_from_text(sc: &mut GameScenario, name: &str, text: &str, kind: SourceKind) -> ObjectId {
    match kind {
        SourceKind::Aura => aura_on_battlefield(sc, P0, name, text),
        SourceKind::Equipment => sc
            .add_creature(P0, name, 0, 0)
            .as_artifact()
            .with_subtypes(vec!["Equipment"])
            .from_oracle_text(text)
            .id(),
    }
}

fn add_sources(
    sc: &mut GameScenario,
    cards: &[(&'static str, &'static str, SourceKind)],
) -> Vec<(&'static str, ObjectId)> {
    cards
        .iter()
        .map(|(name, text, kind)| (*name, source_from_text(sc, name, text, *kind)))
        .collect()
}

/// The target-choice timing of every node of `source`'s abilities and triggers
/// that names its "enchanted/equipped X".
fn host_reference_timings(runner: &GameRunner, source: ObjectId) -> Vec<TargetChoiceTiming> {
    let object = &runner.state().objects[&source];
    let mut definitions: Vec<&AbilityDefinition> = object.abilities.iter().collect();
    definitions.extend(
        object
            .trigger_definitions
            .iter_unchecked()
            .filter_map(|entry| entry.definition.execute.as_deref()),
    );
    let mut timings = Vec::new();
    let mut pending = definitions;
    while let Some(current) = pending.pop() {
        if current
            .effect
            .target_filter()
            .is_some_and(|filter| filter.contains_source_attachment_host())
        {
            timings.push(current.target_choice_timing);
        }
        pending.extend(current.sub_ability.as_deref());
        pending.extend(current.else_ability.as_deref());
    }
    timings
}

/// SHAPE (scope): a host instruction stops targeting its host when it is the
/// whole ability, or when every instruction after it acts on that host or its
/// controller through "it" / "that permanent" / "that land's controller"
/// (CR 115.10a + CR 608.2c). A chain with an instruction that acts on its own
/// subject, reads the host some other way (as a damage source or a count), or
/// is a choice or a gap, and a donor shape, keep base's stack-time target; an
/// instruction that was already untargeted at base keeps that.
#[test]
fn host_instructions_with_parent_anaphor_followers_stop_targeting() {
    let lone = [
        ("Malfunction", MALFUNCTION, SourceKind::Aura),
        ("Claustrophobia", CLAUSTROPHOBIA, SourceKind::Aura),
        (
            "Parallax Dementia",
            PARALLAX_DEMENTIA_LEAVES,
            SourceKind::Aura,
        ),
        ("Pemmin's Aura", PEMMINS_AURA, SourceKind::Aura),
        ("Stamina", STAMINA, SourceKind::Aura),
        (
            "Cloak of the Philosopher",
            CLOAK_OF_THE_PHILOSOPHER,
            SourceKind::Equipment,
        ),
    ];
    let followed_by_host_anaphors = [
        ("Orcish Mine", ORCISH_MINE, SourceKind::Aura),
        ("Assault Suit", ASSAULT_SUIT, SourceKind::Equipment),
        (
            "Enchanted River's Grasp",
            ENCHANTED_RIVERS_GRASP,
            SourceKind::Aura,
        ),
        ("Honest Work", HONEST_WORK, SourceKind::Aura),
        ("Stunning Strike", STUNNING_STRIKE, SourceKind::Aura),
        ("Venarian Gold", VENARIAN_GOLD, SourceKind::Aura),
        ("Infinite Coursework", INFINITE_COURSEWORK, SourceKind::Aura),
        ("Kitnap", KITNAP, SourceKind::Aura),
        ("Wellspring", WELLSPRING, SourceKind::Aura),
        ("Frenzied Fugue", FRENZIED_FUGUE, SourceKind::Aura),
        ("Airtight Alibi", AIRTIGHT_ALIBI, SourceKind::Aura),
    ];
    let kept = [
        ("Bind the Monster", BIND_THE_MONSTER, SourceKind::Aura),
        ("Observed Stasis", OBSERVED_STASIS, SourceKind::Aura),
        ("Disappear", DISAPPEAR, SourceKind::Aura),
        ("Fall from Favor", FALL_FROM_FAVOR, SourceKind::Aura),
        (
            "Hold for Questioning",
            HOLD_FOR_QUESTIONING,
            SourceKind::Aura,
        ),
        ("Mesmerizing Dose", MESMERIZING_DOSE, SourceKind::Aura),
        (
            "Sleep with the Fishes",
            SLEEP_WITH_THE_FISHES,
            SourceKind::Aura,
        ),
        ("So Shiny", SO_SHINY, SourceKind::Aura),
        (
            "Mechanized Production",
            MECHANIZED_PRODUCTION,
            SourceKind::Aura,
        ),
        ("Helm of the Host", HELM_OF_THE_HOST, SourceKind::Equipment),
        ("Mark of Eviction", MARK_OF_EVICTION, SourceKind::Aura),
        (
            "Tamiyo's Compleation",
            TAMIYOS_COMPLEATION,
            SourceKind::Aura,
        ),
        ("Sword of the Paruns", SWORD_OF_THE_PARUNS, SourceKind::Equipment),
        ("Marooned", MAROONED, SourceKind::Aura),
        ("Captivating Glance", CAPTIVATING_GLANCE, SourceKind::Aura),
        (
            "Copy Rig",
            "{1}: This Equipment becomes a copy of equipped creature until end of turn.\nEquip {1}",
            SourceKind::Equipment,
        ),
        (
            "Ability Rig",
            "{1}: This Equipment gains all activated abilities of equipped creature until end of turn.\nEquip {1}",
            SourceKind::Equipment,
        ),
    ];
    let base_untargeted = [(
        "Ephara's Enlightenment",
        EPHARAS_ENLIGHTENMENT,
        SourceKind::Aura,
    )];
    let cocoon = [("Cocoon", COCOON, SourceKind::Aura)];
    let mut sc = GameScenario::new();
    let lone = add_sources(&mut sc, &lone);
    let followed_by_host_anaphors = add_sources(&mut sc, &followed_by_host_anaphors);
    let cocoon = add_sources(&mut sc, &cocoon);
    let kept = add_sources(&mut sc, &kept);
    let base_untargeted = add_sources(&mut sc, &base_untargeted);
    let runner = sc.build();
    let expect = |cards: &[(&str, ObjectId)], timing: TargetChoiceTiming| {
        for (name, id) in cards {
            let timings = host_reference_timings(&runner, *id);
            assert!(!timings.is_empty(), "reach: {name} names its host");
            assert!(
                timings.iter().all(|t| *t == timing),
                "{name}: expected {timing:?}, got {timings:?}"
            );
        }
    };
    expect(&lone, TargetChoiceTiming::Resolution);
    expect(&followed_by_host_anaphors, TargetChoiceTiming::Resolution);
    expect(&kept, TargetChoiceTiming::Stack);
    expect(&base_untargeted, TargetChoiceTiming::Resolution);
    // Cocoon's upkeep rider is an honest gap in this PR, leaving only its enters target.
    assert_eq!(
        host_reference_timings(&runner, cocoon[0].1),
        vec![TargetChoiceTiming::Stack],
        "Cocoon: only the enters trigger keeps its target"
    );
}

/// The target-choice timing of every node in `value` (parsed abilities as JSON)
/// whose slot filter names the source's host; an absent field is the
/// serialized default, `Stack`.
fn host_reference_timings_in_json(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            let names_host = map
                .get("effect")
                .and_then(|effect| effect.get("target"))
                .is_some_and(|target| {
                    let text = target.to_string();
                    text.contains("EnchantedBy") || text.contains("EquippedBy")
                });
            if names_host {
                out.push(
                    map.get("target_choice_timing")
                        .and_then(|t| t.as_str())
                        .unwrap_or("Stack")
                        .to_string(),
                );
            }
            map.values()
                .for_each(|v| host_reference_timings_in_json(v, out));
        }
        serde_json::Value::Array(items) => items
            .iter()
            .for_each(|v| host_reference_timings_in_json(v, out)),
        _ => {}
    }
}

fn parsed_host_timings<T: serde::Serialize>(parsed: &T) -> Vec<String> {
    let mut out = Vec::new();
    host_reference_timings_in_json(&serde_json::to_value(parsed).unwrap(), &mut out);
    out
}

/// Converted GainControl control: Wellspring, "When this Aura enters, gain
/// control of enchanted land until end of turn." — the lone instruction binds
/// the host at resolution and P0 controls the land.
#[test]
fn wellspring_gains_control_of_its_land() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let land = sc.add_basic_land(P1, engine::types::mana::ManaColor::Green);
    let aura = aura_in_hand(&mut sc, P0, "Wellspring", WELLSPRING);
    let mut runner = sc.build();
    runner.cast(aura).target_object(land).commit();
    runner.act(GameAction::PassPriority).expect("pass");
    for _ in 0..8 {
        if runner.state().stack.iter().any(|e| {
            matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == aura)
        }) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        runner.state().stack.iter().any(|e| matches!(
            &e.kind,
            StackEntryKind::TriggeredAbility { source_id, ability, .. }
                if *source_id == aura
                    && ability.target_choice_timing == TargetChoiceTiming::Resolution
        )),
        "reach: the converted ETB is on the stack"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&land].controller,
        P0,
        "P0 gains control of the enchanted land"
    );
}

/// SHAPE (scope, R6-1): a document-level modal spell's modes are parts of one
/// modal ability, never a whole ability, so a lone host instruction in a mode
/// keeps its stack-time target. The same instruction as a whole spell converts.
#[test]
fn a_modal_spell_mode_keeps_its_host_target() {
    let sorcery = ["Sorcery".to_string()];
    let modal = engine::parser::oracle::parse_oracle_text(
        "Choose one —\n• Tap enchanted creature.\n• Draw a card.",
        "Modal Probe",
        &[],
        &sorcery,
        &[],
    );
    assert!(modal.modal.is_some(), "reach: parsed as a modal spell");
    let timings = parsed_host_timings(&modal.abilities);
    assert!(!timings.is_empty(), "reach: a mode names the host");
    assert!(
        timings.iter().all(|t| t == "Stack"),
        "modal modes keep their target: {timings:?}"
    );
    let lone = engine::parser::oracle::parse_oracle_text(
        "Tap enchanted creature.",
        "Lone Probe",
        &[],
        &sorcery,
        &[],
    );
    assert_eq!(
        parsed_host_timings(&lone.abilities),
        vec!["Resolution".to_string()],
        "control: the same instruction as the whole ability converts"
    );
}

/// SHAPE (scope, R6-1): an ability quoted inside a grant is not the card's own
/// ability; only the card's own abilities and triggers convert, so a granted
/// trigger or activated ability keeps its stack-time target.
#[test]
fn a_granted_ability_keeps_its_host_target() {
    let parsed = engine::parser::oracle::parse_oracle_text(
        "Enchant creature\nEnchanted creature has \"Whenever this creature attacks, tap enchanted creature.\" and \"{T}: Untap equipped creature.\"",
        "Grant Probe",
        &["Enchant creature".to_string()],
        &["Enchantment".to_string()],
        &["Aura".to_string()],
    );
    let timings = parsed_host_timings(&parsed.statics);
    assert_eq!(
        timings.len(),
        2,
        "reach: both the granted trigger and the granted activated ability name a host: {timings:?}"
    );
    assert!(
        timings.iter().all(|t| t == "Stack"),
        "granted abilities keep their target: {timings:?}"
    );
    assert!(
        parsed_host_timings(&parsed.triggers).is_empty()
            && parsed_host_timings(&parsed.abilities).is_empty(),
        "reach: the host references live only inside the grant"
    );
}

/// SHAPE (scope, R7-1): a CR 614.15 self-replacement paragraph ("Fateful hour —
/// If …, … instead.") is lowered as its own document item and only later folded
/// into the preceding ability as a `ConditionInstead` follower. Conversion is
/// judged on the composed ability, so neither host instruction converts; the
/// same instruction alone still does.
#[test]
fn a_host_instruction_with_a_self_replacement_paragraph_keeps_its_target() {
    let sorcery = ["Sorcery".to_string()];
    let composed = engine::parser::oracle::parse_oracle_text(
        "Tap enchanted creature.\nFateful hour — If you have 5 or less life, untap enchanted creature instead.",
        "Override Probe",
        &[],
        &sorcery,
        &[],
    );
    assert_eq!(
        composed.abilities.len(),
        1,
        "reach: the paragraph folds into one ability"
    );
    let root = &composed.abilities[0];
    let follower = root
        .sub_ability
        .as_deref()
        .expect("reach: the override is the root's follower");
    assert!(
        matches!(
            follower.condition,
            Some(engine::types::ability::AbilityCondition::ConditionInstead { .. })
        ),
        "reach: the follower is the self-replacement override"
    );
    let json = serde_json::to_string(&composed.abilities).unwrap();
    assert!(
        !json.contains("Unimplemented"),
        "reach: fully parsed: {json}"
    );
    assert_eq!(
        parsed_host_timings(&composed.abilities),
        vec!["Stack".to_string(), "Stack".to_string()],
        "both host instructions of the composed ability keep their target"
    );
    let lone = engine::parser::oracle::parse_oracle_text(
        "Tap enchanted creature.",
        "Lone Probe",
        &[],
        &sorcery,
        &[],
    );
    assert_eq!(
        parsed_host_timings(&lone.abilities),
        vec!["Resolution".to_string()],
        "control: the same instruction as the whole ability converts"
    );
}

/// The Reviewer's r5 probes, and two neighbours, as ETBs whose host instruction
/// is followed by other instructions: not converted, so they keep base's
/// stack-time target.
#[derive(Clone, Copy)]
enum ChainedEtb {
    /// P5-1: "tap enchanted creature. You may put a +1/+1 counter on it.
    /// Create a Treasure token."
    OptionalCounterOnIt,
    /// P5-2: "tap enchanted creature. You gain life equal to its mana value.
    /// Create a Treasure token."
    LifeEqualToItsManaValue,
    /// P5-3: "tap enchanted creature. If you control an artifact, you gain 1
    /// life. Put a +1/+1 counter on it. Create a Treasure token."
    ConditionalLifeThenCounterOnIt,
    /// "tap enchanted creature. It deals 2 damage to you. Create a Treasure
    /// token."
    DependentDamage,
    /// Already untargeted at base (PutCounter): "put a +1/+1 counter on
    /// enchanted creature. Create a Treasure token."
    BaseUntargetedCounter,
}

/// What happens to the enchanted creature before the ETB resolves.
#[derive(Clone, Copy)]
enum HostFate {
    StaysPut,
    BlinkedInResponse,
}

#[derive(Debug, PartialEq, Eq)]
struct EtbOutcome {
    life_change: i32,
    treasures: usize,
    counters: u32,
    host_tapped: bool,
    optional_prompts: usize,
}

/// SYNTHETIC (Oracle-parsed) Aura with `shape`'s ETB, cast on P1's creature;
/// the host is worth MV 3 and the Aura MV 2, so a fallback read of the wrong
/// object shows in the life change.
fn chained_etb(shape: ChainedEtb, fate: HostFate) -> EtbOutcome {
    let body = match shape {
        ChainedEtb::OptionalCounterOnIt => {
            "tap enchanted creature. You may put a +1/+1 counter on it. Create a Treasure token."
        }
        ChainedEtb::LifeEqualToItsManaValue => {
            "tap enchanted creature. You gain life equal to its mana value. Create a Treasure token."
        }
        ChainedEtb::ConditionalLifeThenCounterOnIt => {
            "tap enchanted creature. If you control an artifact, you gain 1 life. Put a +1/+1 counter on it. Create a Treasure token."
        }
        ChainedEtb::DependentDamage => {
            "tap enchanted creature. It deals 2 damage to you. Create a Treasure token."
        }
        ChainedEtb::BaseUntargetedCounter => {
            "put a +1/+1 counter on enchanted creature. Create a Treasure token."
        }
    };
    let text = format!("Enchant creature\nWhen this Aura enters, {body}");
    let (mut runner, aura, host, _) = aura_etb_on_stack("Probe Charm", &text, 2, Bystander::Absent);
    runner.state_mut().objects.get_mut(&host).unwrap().mana_cost = ManaCost::generic(3);
    runner.state_mut().objects.get_mut(&aura).unwrap().mana_cost = ManaCost::generic(2);
    let expected_timing = match shape {
        ChainedEtb::BaseUntargetedCounter => TargetChoiceTiming::Resolution,
        ChainedEtb::OptionalCounterOnIt
        | ChainedEtb::LifeEqualToItsManaValue
        | ChainedEtb::ConditionalLifeThenCounterOnIt
        | ChainedEtb::DependentDamage => TargetChoiceTiming::Stack,
    };
    assert!(
        runner.state().stack.iter().any(|e| matches!(
            &e.kind,
            StackEntryKind::TriggeredAbility { source_id, ability, .. }
                if *source_id == aura && ability.target_choice_timing == expected_timing
        )),
        "reach: the ETB is on the stack with its head at {expected_timing:?}"
    );
    let life_before = runner.state().players[P0.0 as usize].life;
    if let HostFate::BlinkedInResponse = fate {
        blink(&mut runner, host);
    }
    let mut optional_prompts = 0;
    let mut settled = false;
    for _ in 0..64 {
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                settled = true;
                break;
            }
            // A paused optional instruction is answered even once the stack
            // is empty: the ETB is still resolving.
            WaitingFor::OptionalEffectChoice { .. } => {
                optional_prompts += 1;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            ref other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the ETB resolves");
    }
    let s = runner.state();
    assert!(settled, "reach: the ETB finished resolving");
    assert!(s.stack.is_empty(), "reach: the stack is empty");
    assert!(
        matches!(s.waiting_for, WaitingFor::Priority { .. }),
        "reach: the game is back at priority, not paused mid-resolution: {:?}",
        s.waiting_for
    );
    EtbOutcome {
        life_change: s.players[P0.0 as usize].life - life_before,
        treasures: s
            .battlefield
            .iter()
            .filter(|id| s.objects[id].is_token && s.objects[id].name == "Treasure")
            .count(),
        counters: s.objects[&host]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        host_tapped: s.objects[&host].tapped,
        optional_prompts,
    }
}

/// P5-1, positive control: with the creature in place the targeted chain
/// resolves fully against it, as at base: tapped, the optional counter is
/// offered once and accepted, and the Treasure is created.
#[test]
fn optional_counter_chain_with_its_host_in_place() {
    assert_eq!(
        chained_etb(ChainedEtb::OptionalCounterOnIt, HostFate::StaysPut),
        EtbOutcome {
            life_change: 0,
            treasures: 1,
            counters: 1,
            host_tapped: true,
            optional_prompts: 1,
        }
    );
}

/// P5-1: the creature is blinked in response. The chain keeps base's target, so
/// with that target gone the ETB does nothing at all — no prompt, no counter on
/// the returned creature, no Treasure (CR 608.2b, as at base).
#[test]
fn optional_counter_chain_with_its_host_blinked_does_nothing() {
    assert_eq!(
        chained_etb(ChainedEtb::OptionalCounterOnIt, HostFate::BlinkedInResponse),
        EtbOutcome {
            life_change: 0,
            treasures: 0,
            counters: 0,
            host_tapped: false,
            optional_prompts: 0,
        }
    );
}

/// P5-2, positive control: "its mana value" is the creature's, 3.
#[test]
fn life_equal_to_its_mana_value_with_its_host_in_place() {
    let outcome = chained_etb(ChainedEtb::LifeEqualToItsManaValue, HostFate::StaysPut);
    assert_eq!(
        outcome.life_change, 3,
        "the enchanted creature's mana value"
    );
    assert_eq!(outcome.treasures, 1);
    assert!(outcome.host_tapped);
}

/// P5-2: blinked in response, nothing happens; in particular no life from the
/// Aura's or the returned creature's mana value.
#[test]
fn life_equal_to_its_mana_value_with_its_host_blinked_does_nothing() {
    let outcome = chained_etb(
        ChainedEtb::LifeEqualToItsManaValue,
        HostFate::BlinkedInResponse,
    );
    assert_eq!(outcome.life_change, 0);
    assert_eq!(outcome.treasures, 0);
    assert!(!outcome.host_tapped);
}

/// P5-3, positive control: with the creature in place the targeted chain
/// resolves against it; no artifact, so no life, and the Treasure is created.
#[test]
fn conditional_then_counter_chain_with_its_host_in_place() {
    let outcome = chained_etb(
        ChainedEtb::ConditionalLifeThenCounterOnIt,
        HostFate::StaysPut,
    );
    assert!(outcome.host_tapped, "the enchanted creature is tapped");
    assert_eq!(outcome.life_change, 0, "no artifact, so no life");
    assert_eq!(outcome.treasures, 1);
    assert_eq!(outcome.optional_prompts, 0);
}

/// P5-3: blinked in response, nothing happens.
#[test]
fn conditional_then_counter_chain_with_its_host_blinked_does_nothing() {
    assert_eq!(
        chained_etb(
            ChainedEtb::ConditionalLifeThenCounterOnIt,
            HostFate::BlinkedInResponse
        ),
        EtbOutcome {
            life_change: 0,
            treasures: 0,
            counters: 0,
            host_tapped: false,
            optional_prompts: 0,
        }
    );
}

/// "It deals 2 damage to you": blinked in response, nothing happens.
#[test]
fn dependent_damage_chain_with_its_host_blinked_does_nothing() {
    let outcome = chained_etb(ChainedEtb::DependentDamage, HostFate::BlinkedInResponse);
    assert_eq!(outcome.life_change, 0);
    assert_eq!(outcome.treasures, 0);
}

/// Base-untargeted (PutCounter) with the creature in place: same as base.
#[test]
fn base_untargeted_counter_then_treasure_with_its_host_in_place() {
    let outcome = chained_etb(ChainedEtb::BaseUntargetedCounter, HostFate::StaysPut);
    assert_eq!(
        outcome.counters, 1,
        "the enchanted creature gets the counter"
    );
    assert_eq!(outcome.treasures, 1);
}

/// Base-untargeted (PutCounter), creature blinked in response. Base put the
/// counter on the returned creature, a new object the Aura was never attached
/// to; now there is no provable host and the counter goes nowhere (the accepted
/// difference from base). The Treasure is created, as at base.
#[test]
fn base_untargeted_counter_then_treasure_with_its_host_blinked_counters_nothing() {
    let outcome = chained_etb(
        ChainedEtb::BaseUntargetedCounter,
        HostFate::BlinkedInResponse,
    );
    assert_eq!(outcome.counters, 0, "the returned creature gets no counter");
    assert_eq!(outcome.treasures, 1, "the Treasure is created, as at base");
}

// --- Host instructions followed by host anaphors (CR 115.10a + CR 608.2c) ---

/// Whether `source` has a triggered ability on the stack.
fn trigger_on_stack(state: &GameState, source: ObjectId) -> bool {
    state.stack.iter().any(|e| {
        matches!(&e.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == source)
    })
}

/// What a no-choice drive saw while it ran.
#[derive(Debug, Default)]
struct Watched {
    /// "You may" prompts offered (and answered as the drive was told).
    optional_prompts: usize,
    /// Whether a triggered ability of the watched source was ever on the stack.
    trigger_seen: bool,
}

/// Answer prompts the way a player with no further choices would — pass
/// priority, identity trigger order, no attackers, no blockers — until `done`,
/// answering "you may" with `accept`. CR 115.10a: nothing on these boards
/// asks for a target after the casts, so a target prompt is a failure.
fn drive_until(
    runner: &mut GameRunner,
    watch: ObjectId,
    accept: bool,
    done: impl Fn(&GameRunner) -> bool,
) -> Watched {
    let mut watched = Watched::default();
    for _ in 0..600 {
        watched.trigger_seen |= trigger_on_stack(runner.state(), watch);
        if done(runner) {
            return watched;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                watched.optional_prompts += 1;
                GameAction::DecideOptionalEffect { accept }
            }
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the no-choice answer is legal");
    }
    panic!(
        "never reached the awaited state; turn {} phase {:?} waiting {:?}",
        runner.state().turn_number,
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn stack_settled(runner: &GameRunner) -> bool {
    runner.state().stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
}

/// Cast the Aura `aura` at `host` and resolve only the Aura spell, leaving its
/// enters trigger waiting on the stack; then P0 passes so P1 may respond.
fn aura_etb_awaiting_response(runner: &mut GameRunner, aura: ObjectId, host: ObjectId, x: u32) {
    let cast = runner.cast(aura).target_object(host);
    let cast = if x > 0 { cast.x(x) } else { cast };
    let _ = cast.commit();
    for _ in 0..8 {
        if trigger_on_stack(runner.state(), aura) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        trigger_on_stack(runner.state(), aura),
        "reach: the enters trigger is on the stack"
    );
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: the Aura is attached to the host"
    );
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach: P1 holds priority with the enters trigger on the stack"
    );
}

/// Cast P1's instant `spell` at `target` and resolve it alone (the enters
/// trigger below it stays on the stack).
fn p1_responds(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let _ = runner.cast(spell).target_object(target).commit();
    for _ in 0..8 {
        if runner.state().objects[&spell].zone != Zone::Stack {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert_ne!(
        runner.state().objects[&spell].zone,
        Zone::Stack,
        "reach: the response resolved"
    );
}

fn counter_count(state: &GameState, id: ObjectId, kind: &CounterType) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

/// PAIRED POSITIVE CONTROL for
/// `venarian_gold_with_its_host_phased_out_puts_sleep_counters_on_nothing`.
///
/// That test asserts three times that no sleep counters land anywhere, which is
/// exactly the shape that passes vacuously if the enters trigger's X read
/// regresses: with zero counters placed, "none on the host" and "none on the
/// Aura" both hold. This test pins the same Aura at the same announced X against
/// a live host, so the trigger must place TWO sleep counters. It flips if the
/// `CostXPaid` read behind that trigger ever returns 0.
#[test]
fn venarian_gold_etb_places_x_sleep_counters_on_a_live_host() {
    let sleep = engine::types::counter::parse_counter_type("sleep");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let gold = sc
        .add_spell_to_hand(P0, "Venarian Gold", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                engine::types::mana::ManaCostShard::X,
                engine::types::mana::ManaCostShard::Blue,
                engine::types::mana::ManaCostShard::Blue,
            ],
            generic: 0,
        })
        .from_oracle_text_with_keywords(&["enchant"], VENARIAN_GOLD)
        .id();
    sc.with_mana_pool(P0, pool(2, 2));
    let mut runner = sc.build();

    aura_etb_awaiting_response(&mut runner, gold, host, 2);
    drive_until(&mut runner, gold, false, stack_settled);

    let s = runner.state();
    assert_eq!(
        counter_count(s, host, &sleep),
        2,
        "X=2 puts two sleep counters on a live host: {:?}",
        s.objects[&host].counters(Reader::Outside)
    );
    assert!(s.objects[&host].tapped, "and taps it");
}

/// CR 702.26b + CR 608.2h: Venarian Gold's enters trigger waits on the stack and
/// P1 phases the enchanted creature out with Slip Out the Back (the Aura phases
/// out with it, indirectly). A phased-out creature is treated as though it
/// doesn't exist, so "tap enchanted creature" does nothing, and neither does
/// "put X sleep counters on it": the counters go nowhere — not on the Aura, not
/// on the creature once it phases back in.
#[test]
fn venarian_gold_with_its_host_phased_out_puts_sleep_counters_on_nothing() {
    let sleep = engine::types::counter::parse_counter_type("sleep");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let gold = sc
        .add_spell_to_hand(P0, "Venarian Gold", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                engine::types::mana::ManaCostShard::X,
                engine::types::mana::ManaCostShard::Blue,
                engine::types::mana::ManaCostShard::Blue,
            ],
            generic: 0,
        })
        .from_oracle_text_with_keywords(&["enchant"], VENARIAN_GOLD)
        .id();
    let slip = sc
        .add_spell_to_hand_from_oracle(P1, "Slip Out the Back", true, SLIP_OUT_THE_BACK)
        .with_mana_cost(free_cost())
        .id();
    sc.with_mana_pool(P0, pool(2, 2));
    let mut runner = sc.build();

    aura_etb_awaiting_response(&mut runner, gold, host, 2);
    p1_responds(&mut runner, slip, host);
    let s = runner.state();
    assert!(
        !s.objects[&host].is_phased_in(),
        "reach: the host phased out"
    );
    assert!(
        !s.objects[&gold].is_phased_in(),
        "reach: the Aura phased out with it (indirect phasing)"
    );
    assert_eq!(
        counter_count(s, host, &CounterType::Plus1Plus1),
        1,
        "reach: Slip Out the Back's counter is on the host"
    );

    drive_until(&mut runner, gold, false, stack_settled);
    let s = runner.state();
    assert!(
        s.objects[&gold]
            .counters(Reader::Outside)
            .values()
            .all(|n| *n == 0),
        "the Aura gets no counters: {:?}",
        s.objects[&gold].counters(Reader::Outside)
    );
    assert_eq!(counter_count(s, host, &sleep), 0, "no sleep counters");
    assert_eq!(
        counter_count(s, host, &CounterType::Plus1Plus1),
        1,
        "only Slip Out the Back's counter"
    );

    // CR 502.1: P1's next untap step phases the creature back in.
    drive_until(&mut runner, gold, false, |r| {
        r.state().active_player == P1 && r.state().phase == Phase::PreCombatMain && stack_settled(r)
    });
    let s = runner.state();
    assert!(s.objects[&host].is_phased_in(), "reach: phased back in");
    assert_eq!(counter_count(s, host, &sleep), 0, "still no sleep counters");
}

/// CR 115.10a + CR 702.11b: Honest Work's enters trigger waits on the stack and
/// P1 gives the enchanted creature hexproof with Snakeskin Veil. The trigger
/// never targeted it, so it still taps the creature and removes all its
/// counters — the Veil's +1/+1 counter included.
#[test]
fn honest_work_taps_and_clears_a_host_given_hexproof_in_response() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let work = aura_in_hand(&mut sc, P0, "Honest Work", HONEST_WORK);
    let veil = sc
        .add_spell_to_hand_from_oracle(P1, "Snakeskin Veil", true, SNAKESKIN_VEIL)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = sc.build();

    aura_etb_awaiting_response(&mut runner, work, host, 0);
    p1_responds(&mut runner, veil, host);
    let s = runner.state();
    assert!(
        s.objects[&host].has_keyword(&Keyword::Hexproof),
        "reach: the Veil gave the host hexproof"
    );
    assert_eq!(counter_count(s, host, &CounterType::Plus1Plus1), 1);

    drive_until(&mut runner, work, false, stack_settled);
    let s = runner.state();
    assert!(s.objects[&host].tapped, "the enchanted creature is tapped");
    assert!(
        s.objects[&host]
            .counters(Reader::Outside)
            .values()
            .all(|n| *n == 0),
        "all its counters are removed: {:?}",
        s.objects[&host].counters(Reader::Outside)
    );
}

/// From P0's end step into P1's upkeep.
fn enter_p1_upkeep(runner: &mut GameRunner) {
    {
        let state = runner.state_mut();
        state.phase = Phase::End;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().phase, Phase::Upkeep, "reach: P1's upkeep");
    assert_eq!(runner.state().active_player, P1, "reach: P1's turn");
}

fn equipment_on_battlefield(sc: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    sc.add_creature(P0, name, 0, 0)
        .as_artifact()
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(text)
        .id()
}

/// Equip `equipment` to `creature` through its Equip ability.
fn equip_to(runner: &mut GameRunner, equipment: ObjectId, creature: ObjectId) {
    let index = ability_index(runner, equipment, |e| matches!(e, Effect::Attach { .. }));
    runner
        .activate(equipment, index)
        .target_object(creature)
        .resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(creature)),
        "reach: equipped"
    );
}

/// CR 115.10a + CR 702.18a + CR 603.5: P0's tapped creature wears Assault Suit
/// and then Lightning Greaves (each Equip targeted it before it had shroud,
/// CR 702.6a). At P1's upkeep the Suit's "you may" is offered, and accepting
/// gives P1 the shrouded creature and untaps it; control returns at end of
/// turn.
#[test]
fn assault_suit_hands_over_its_shrouded_creature() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let creature = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let suit = equipment_on_battlefield(&mut sc, "Assault Suit", ASSAULT_SUIT);
    let greaves = equipment_on_battlefield(&mut sc, "Lightning Greaves", LIGHTNING_GREAVES);
    sc.with_mana_pool(P0, pool(0, 3));
    let mut runner = sc.build();
    equip_to(&mut runner, suit, creature);
    equip_to(&mut runner, greaves, creature);
    set_tapped(&mut runner, creature, true);
    assert!(
        runner.state().objects[&creature].has_keyword(&Keyword::Shroud),
        "reach: the creature has shroud"
    );

    enter_p1_upkeep(&mut runner);
    let watched = drive_until(&mut runner, suit, true, stack_settled);
    assert!(
        watched.trigger_seen,
        "reach: the Suit's trigger was on the stack"
    );
    assert_eq!(watched.optional_prompts, 1, "the \"you may\" is offered");
    let s = runner.state();
    assert_eq!(s.objects[&creature].controller, P1, "P1 gains control");
    assert!(!s.objects[&creature].tapped, "and untaps it");

    let turn = runner.state().turn_number;
    drive_until(&mut runner, suit, true, |r| {
        r.state().turn_number > turn && stack_settled(r)
    });
    assert_eq!(
        runner.state().objects[&creature].controller,
        P0,
        "control returns at end of turn"
    );
}

/// CR 608.2d + CR 603.5: an unattached Assault Suit's trigger still goes on the
/// stack (P1's upkeep), but with no equipped creature its "you may" is an
/// impossible option, so it is not offered, and its "If you do, untap it" never
/// runs — the tapped Suit stays tapped and nothing changes control.
#[test]
fn unattached_assault_suit_offers_no_impossible_choice() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let creature = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let suit = equipment_on_battlefield(&mut sc, "Assault Suit", ASSAULT_SUIT);
    let mut runner = sc.build();
    set_tapped(&mut runner, suit, true);

    enter_p1_upkeep(&mut runner);
    let watched = drive_until(&mut runner, suit, true, stack_settled);
    assert!(
        watched.trigger_seen,
        "reach: the Suit's trigger was on the stack"
    );
    assert_eq!(watched.optional_prompts, 0, "no impossible \"you may\"");
    let s = runner.state();
    assert!(s.objects[&suit].tapped, "the Suit stays tapped");
    assert_eq!(s.objects[&suit].controller, P0);
    assert_eq!(s.objects[&creature].controller, P0, "no control change");
}

/// CR 701.24c + CR 400.3: Dramatic Accusation's "{U}{U}: Shuffle enchanted
/// creature into its owner's library" puts the host into its OWNER's library and
/// randomizes that library.
///
/// PAIRED POSITIVE CONTROL for the departed-host test below: it proves the
/// ability is reachable through the activation pipeline and that the shuffle
/// assertion there can actually fire, so that test cannot pass merely because
/// nothing resolved.
#[test]
fn dramatic_accusation_shuffles_a_live_host_into_its_owners_library() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P1, &["Bears Card A", "Bears Card B", "Bears Card C"]);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Dramatic Accusation", DRAMATIC_ACCUSATION);
    sc.with_mana_pool(P0, pool(2, 0));
    let mut runner = sc.build();
    attach(&mut runner, aura, host);

    let index = ability_index(&runner, aura, |e| matches!(e, Effect::ChangeZone { .. }));
    let outcome = runner.activate(aura, index).resolve();

    let state = outcome.state();
    assert_eq!(
        state.objects[&host].zone,
        Zone::Library,
        "the host moves into a library"
    );
    assert!(
        state.players[P1.0 as usize].library.contains(&host),
        "into its OWNER's library, not the activator's"
    );
    assert!(
        outcome.events().iter().any(|e| matches!(
            e,
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } if *player_id == P1
        )),
        "the owner's library is shuffled (CR 701.24c): {:?}",
        outcome.events()
    );
}

/// CR 701.24c + CR 608.2h: the enchanted creature leaves in response, so the
/// ability's head has nothing to move — and the owner's library is shuffled all
/// the same. CR 701.24c makes the randomization unconditional on the objects
/// being in the zone they were expected to be in; CR 608.2h supplies the owner
/// from the departed creature's last known information. The host is P1's and the
/// Aura is P0's, so "its owner's library" is not the activator's.
#[test]
fn dramatic_accusation_shuffles_a_departed_hosts_owners_library() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P1, &["Bears Card A", "Bears Card B", "Bears Card C"]);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Dramatic Accusation", DRAMATIC_ACCUSATION);
    let blade = sc
        .add_spell_to_hand_from_oracle(P1, "Doom Blade", true, DOOM_BLADE)
        .with_mana_cost(free_cost())
        .id();
    sc.with_mana_pool(P0, pool(2, 0));
    let mut runner = sc.build();
    attach(&mut runner, aura, host);

    let index = ability_index(&runner, aura, |e| matches!(e, Effect::ChangeZone { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: aura,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation is legal");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the ability is on the stack"
    );

    // The activator keeps priority after activating (CR 602.2b), so hand it to
    // P1 before casting the response.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ) {
        runner.act(GameAction::PassPriority).expect("P0 passes");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "reach: P1 holds priority with the ability on the stack"
    );

    p1_responds(&mut runner, blade, host);
    let s = runner.state();
    assert_eq!(
        s.objects[&host].zone,
        Zone::Graveyard,
        "reach: the host departed"
    );
    assert_eq!(
        s.objects[&aura].zone,
        Zone::Graveyard,
        "reach: the Aura followed it as a state-based action"
    );
    assert_eq!(
        s.stack.len(),
        1,
        "reach: the ability is still on the stack after its source left"
    );

    drive_until(&mut runner, aura, false, stack_settled);
    let s = runner.state();
    assert_eq!(
        s.objects[&host].zone,
        Zone::Graveyard,
        "the head had nothing to move"
    );
    assert!(
        !s.players[P1.0 as usize].library.contains(&host),
        "the departed host is not in the library"
    );
    assert!(
        s.player_actions_this_turn
            .contains(&(P1, PlayerActionKind::ShuffledLibrary)),
        "the owner's library is shuffled anyway (CR 701.24c): {:?}",
        s.player_actions_this_turn
    );
}

/// CR 701.24c + CR 702.26b + CR 608.2h: the enchanted creature phases out in
/// response (the Aura phases out with it, indirectly), so the ability's head
/// cannot affect it — a phased-out permanent is treated as though it doesn't
/// exist — yet the owner's library is shuffled all the same. CR 701.24c makes
/// the randomization unconditional on the objects being in the zone they were
/// expected to be in; the host never left the battlefield, so its owner (P1, not
/// the activator) is known. Companion to the departed-host test above.
#[test]
fn dramatic_accusation_shuffles_a_phased_out_hosts_owners_library() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P1, &["Bears Card A", "Bears Card B", "Bears Card C"]);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Dramatic Accusation", DRAMATIC_ACCUSATION);
    let slip = sc
        .add_spell_to_hand_from_oracle(P1, "Slip Out the Back", true, SLIP_OUT_THE_BACK)
        .with_mana_cost(free_cost())
        .id();
    sc.with_mana_pool(P0, pool(2, 0));
    let mut runner = sc.build();
    attach(&mut runner, aura, host);

    let index = ability_index(&runner, aura, |e| matches!(e, Effect::ChangeZone { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: aura,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation is legal");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ) {
        runner.act(GameAction::PassPriority).expect("P0 passes");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "reach: P1 holds priority with the ability on the stack"
    );

    p1_responds(&mut runner, slip, host);
    let s = runner.state();
    assert!(
        !s.objects[&host].is_phased_in(),
        "reach: the host phased out"
    );
    assert!(
        !s.objects[&aura].is_phased_in(),
        "reach: the Aura phased out with it (indirect phasing)"
    );
    assert_eq!(
        s.stack.len(),
        1,
        "reach: the ability is still on the stack after its source phased out"
    );

    drive_until(&mut runner, aura, false, stack_settled);
    let s = runner.state();
    assert_eq!(
        s.objects[&host].zone,
        Zone::Battlefield,
        "the head could not affect a phased-out host"
    );
    assert!(
        s.player_actions_this_turn
            .contains(&(P1, PlayerActionKind::ShuffledLibrary)),
        "the owner's library is shuffled anyway (CR 701.24c): {:?}",
        s.player_actions_this_turn
    );
}

const REALITY_RIPPLE: &str = "Target artifact, creature, or land phases out. (While it's phased out, it's treated as though it doesn't exist. It phases in before its controller untaps during their next untap step.)";

/// CR 113.7a + CR 608.2h + CR 702.26b: Orcish Mine's last-counter trigger is
/// on the stack when P1 phases the enchanted land out (the Mine phases out
/// with it, indirectly). "Destroy enchanted land" cannot affect a phased-out
/// permanent, so the land stays; the trigger exists independently of its
/// source, and "that land's controller" is still known (phasing changes no
/// control, CR 702.26d), so that player is dealt 2 damage.
#[test]
fn orcish_mine_damages_a_phased_out_lands_controller() {
    let ore = engine::types::counter::parse_counter_type("ore");
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let land = sc.add_basic_land(P1, engine::types::mana::ManaColor::Red);
    let mine = aura_on_battlefield(&mut sc, P0, "Orcish Mine", ORCISH_MINE);
    // The enters-with-three-counters replacement is not under test.
    sc.with_counter(mine, ore.clone(), 1);
    let ripple = sc
        .add_spell_to_hand_from_oracle(P1, "Reality Ripple", true, REALITY_RIPPLE)
        .with_mana_cost(free_cost())
        .id();
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let mut runner = sc.build();
    attach(&mut runner, mine, land);

    // From P1's end step into P0's upkeep: the upkeep removal takes the last
    // ore counter and the last-counter trigger goes on the stack.
    {
        let state = runner.state_mut();
        state.phase = Phase::End;
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0, "reach: P0's upkeep");
    for _ in 0..64 {
        let s = runner.state();
        let ore_left = s.objects[&mine]
            .counters(Reader::Outside)
            .get(&ore)
            .copied()
            .unwrap_or(0);
        if ore_left == 0
            && trigger_on_stack(s, mine)
            && matches!(s.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            break;
        }
        assert!(
            !(s.stack.is_empty() && ore_left == 0),
            "the last-counter trigger never reached the stack"
        );
        let action = match &s.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the no-choice answer is legal");
    }
    assert!(
        trigger_on_stack(runner.state(), mine),
        "reach: the last-counter trigger is on the stack"
    );
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach: P1 holds priority with the trigger on the stack"
    );

    p1_responds(&mut runner, ripple, land);
    let s = runner.state();
    assert!(
        !s.objects[&land].is_phased_in(),
        "reach: the land phased out"
    );
    assert!(
        !s.objects[&mine].is_phased_in(),
        "reach: the Mine phased out with it (indirect phasing)"
    );
    assert!(
        trigger_on_stack(s, mine),
        "reach: the trigger is still on the stack after its source phased out"
    );

    drive_until(&mut runner, mine, false, stack_settled);
    let s = runner.state();
    assert_eq!(
        s.objects[&land].zone,
        Zone::Battlefield,
        "the head could not destroy a phased-out land"
    );
    assert_eq!(
        s.players[P1.0 as usize].life, 18,
        "CR 113.7a + CR 608.2h: the trigger still deals 2 damage to that land's controller"
    );
    assert_eq!(
        s.players[P0.0 as usize].life, 20,
        "not the Mine's controller"
    );
}

// --- Sources moved by their own cost, read by filter (the Crowns) ---

/// The kind of creature a Crown enchants.
#[derive(Clone, Copy)]
enum CrownHost {
    /// Goblin Raider, a Goblin Warrior.
    Goblin,
    /// Nameless Race, a creature with no creature types.
    NoCreatureTypes,
    /// Woodland Changeling (CR 702.73a: every creature type).
    Changeling,
    /// Amoeboid Changeling, which can lose them all.
    AmoeboidChangeling,
}

/// A Crown on P0's creature. P0's Goblin Chariot and P1's Goblin Brigand are
/// Goblin Warriors; P0's Grizzly Bears is a Bear. All are 2/2.
struct CrownBoard {
    runner: GameRunner,
    crown: ObjectId,
    host: ObjectId,
    own_goblin: ObjectId,
    their_goblin: ObjectId,
    bear: ObjectId,
    /// Raging Goblin in P0's hand, free to cast.
    late_goblin: ObjectId,
    /// Slip Out the Back in P1's hand, free to cast.
    slip: ObjectId,
    /// Unsummon in P1's hand, free to cast.
    unsummon: ObjectId,
}

fn crown_board(name: &str, text: &str, kind: CrownHost) -> CrownBoard {
    let goblin = || vec!["Goblin", "Warrior"];
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let host = match kind {
        CrownHost::Goblin => sc
            .add_creature(P0, "Goblin Raider", 2, 2)
            .with_subtypes(goblin())
            .id(),
        CrownHost::NoCreatureTypes => sc.add_creature(P0, "Nameless Race", 2, 2).id(),
        CrownHost::Changeling => sc
            .add_creature(P0, "Woodland Changeling", 2, 2)
            .with_subtypes(vec!["Shapeshifter"])
            .with_keyword(Keyword::Changeling)
            .id(),
        CrownHost::AmoeboidChangeling => sc
            .add_creature(P0, "Amoeboid Changeling", 1, 1)
            .with_subtypes(vec!["Shapeshifter"])
            .from_oracle_text_with_keywords(&["Changeling"], AMOEBOID_CHANGELING)
            .id(),
    };
    let own_goblin = sc
        .add_creature(P0, "Goblin Chariot", 2, 2)
        .with_subtypes(goblin())
        .id();
    let their_goblin = sc
        .add_creature(P1, "Goblin Brigand", 2, 2)
        .with_subtypes(goblin())
        .id();
    let bear = sc
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let late_goblin = sc
        .add_creature_to_hand(P0, "Raging Goblin", 1, 1)
        .with_subtypes(vec!["Goblin", "Berserker"])
        .with_mana_cost(free_cost())
        .id();
    let slip = sc
        .add_spell_to_hand_from_oracle(P1, "Slip Out the Back", true, SLIP_OUT_THE_BACK)
        .with_mana_cost(free_cost())
        .id();
    let unsummon = sc
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .with_mana_cost(free_cost())
        .id();
    let crown = aura_on_battlefield(&mut sc, P0, name, text);
    let mut runner = sc.build();
    runner.state_mut().all_creature_types =
        ["Bear", "Berserker", "Goblin", "Shapeshifter", "Warrior"]
            .map(String::from)
            .to_vec();
    attach(&mut runner, crown, host);
    CrownBoard {
        runner,
        crown,
        host,
        own_goblin,
        their_goblin,
        bear,
        late_goblin,
        slip,
        unsummon,
    }
}

impl CrownBoard {
    /// Sacrifice the Crown to activate its ability, leaving it on the stack.
    fn sacrifice_crown(&mut self) {
        activate_moving_source(
            &mut self.runner,
            self.crown,
            |e| matches!(e, Effect::PumpAll { .. } | Effect::GenericEffect { .. }),
            Zone::Graveyard,
        );
    }

    /// P1 casts `spell` at the enchanted creature in response.
    fn p1_responds_at_host(&mut self, spell: ObjectId) {
        self.runner
            .act(GameAction::PassPriority)
            .expect("P0 passes");
        p1_responds(&mut self.runner, spell, self.host);
    }

    fn size(&self, id: ObjectId) -> (i32, i32) {
        size(&self.runner, id)
    }
}

fn size(runner: &GameRunner, id: ObjectId) -> (i32, i32) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside).expect("a power"),
        object.toughness(Reader::Outside).expect("a toughness"),
    )
}

/// CR 611.2c + CR 608.2h: Crown of Vigor pumps the creature it was attached to
/// and every other creature sharing a creature type with it, whoever controls
/// them, once each, until end of turn.
#[test]
fn crown_of_vigor_pumps_its_host_and_every_sharer() {
    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::Goblin);
    b.sacrifice_crown();
    assert_eq!(
        b.size(b.host),
        (2, 2),
        "reach: the static bonus ended with the Crown"
    );
    resolve_stack(&mut b.runner);
    assert_eq!(b.size(b.host), (3, 3), "the enchanted creature, once");
    assert_eq!(b.size(b.own_goblin), (3, 3), "your sharing creature");
    assert_eq!(b.size(b.their_goblin), (3, 3), "an opponent's too");
    assert_eq!(b.size(b.bear), (2, 2), "a Bear shares nothing");

    // CR 611.2c: the set of affected objects was fixed as the effect began.
    b.runner.cast(b.late_goblin).resolve();
    assert_eq!(
        b.runner.state().objects[&b.late_goblin].zone,
        Zone::Battlefield,
        "reach: another Goblin entered"
    );
    assert_eq!(b.size(b.late_goblin), (1, 1), "a later Goblin gets nothing");
    assert_eq!(
        b.size(b.own_goblin),
        (3, 3),
        "reach: the effect is still on"
    );

    let turn = b.runner.state().turn_number;
    drive_until(&mut b.runner, b.crown, false, |r| {
        r.state().turn_number > turn && stack_settled(r)
    });
    for id in [b.host, b.own_goblin, b.their_goblin] {
        assert_eq!(b.size(id), (2, 2), "the bonus ended at cleanup");
    }
}

/// The other four Crowns: everything the sentence gives reaches the enchanted
/// creature and a sharer, and nothing reaches the Bear.
#[test]
fn the_other_crowns_give_all_they_print() {
    let protection = |color| Keyword::Protection(ProtectionTarget::Color(color));
    for (name, text, pumped, keywords) in [
        (
            "Crown of Ascension",
            CROWN_OF_ASCENSION,
            (2, 2),
            vec![Keyword::Flying],
        ),
        (
            "Crown of Awe",
            CROWN_OF_AWE,
            (2, 2),
            vec![protection(ManaColor::Black), protection(ManaColor::Red)],
        ),
        (
            "Crown of Fury",
            CROWN_OF_FURY,
            (3, 2),
            vec![Keyword::FirstStrike],
        ),
        ("Crown of Suspicion", CROWN_OF_SUSPICION, (4, 1), vec![]),
    ] {
        let mut b = crown_board(name, text, CrownHost::Goblin);
        b.sacrifice_crown();
        let has = |b: &CrownBoard, id: ObjectId, keyword: &Keyword| {
            b.runner.state().objects[&id].has_keyword(keyword)
        };
        assert_eq!(b.size(b.host), (2, 2), "reach ({name}): the static ended");
        for keyword in &keywords {
            assert!(!has(&b, b.host, keyword), "reach ({name}): {keyword:?}");
        }
        resolve_stack(&mut b.runner);
        for id in [b.host, b.own_goblin, b.their_goblin] {
            assert_eq!(b.size(id), pumped, "({name}) size");
            for keyword in &keywords {
                assert!(has(&b, id, keyword), "({name}) gains {keyword:?}");
            }
        }
        assert_eq!(b.size(b.bear), (2, 2), "({name}) the Bear is not pumped");
        for keyword in &keywords {
            assert!(!has(&b, b.bear, keyword), "({name}) nor gains {keyword:?}");
        }
    }
}

/// CR 608.2h: the enchanted creature left in response, so "it" in "share a
/// creature type with it" is read from its last known information.
#[test]
fn crown_of_vigor_host_bounced_still_pumps_the_sharers() {
    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::Goblin);
    b.sacrifice_crown();
    b.p1_responds_at_host(b.unsummon);
    assert_eq!(
        b.runner.state().objects[&b.host].zone,
        Zone::Hand,
        "reach: the enchanted creature left"
    );
    resolve_stack(&mut b.runner);
    assert_eq!(b.size(b.own_goblin), (3, 3), "your sharer is pumped");
    assert_eq!(b.size(b.their_goblin), (3, 3), "an opponent's too");
    assert_eq!(b.size(b.bear), (2, 2), "the Bear is not");
}

/// CR 400.7: the enchanted creature blinked in response is a new object, but it
/// is one of the "other creatures" that share a type with the one that left.
#[test]
fn crown_of_vigor_host_blinked_is_pumped_as_a_sharer() {
    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::Goblin);
    b.sacrifice_crown();
    blink(&mut b.runner, b.host);
    resolve_stack(&mut b.runner);
    assert_eq!(b.size(b.host), (3, 3), "the returned Goblin shares a type");
    assert_eq!(b.size(b.own_goblin), (3, 3));
    assert_eq!(b.size(b.bear), (2, 2));
}

/// The other half of the blinked case: a host with no creature types returns as
/// a new object that is neither the enchanted creature nor a sharer.
#[test]
fn crown_of_vigor_typeless_host_blinked_pumps_nothing() {
    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::NoCreatureTypes);
    b.sacrifice_crown();
    blink(&mut b.runner, b.host);
    resolve_stack(&mut b.runner);
    for id in [b.host, b.own_goblin, b.their_goblin, b.bear] {
        assert_eq!(b.size(id), (2, 2));
    }
}

/// CR 702.26b + CR 702.26d: a phased-out enchanted creature can't be pumped,
/// but it is still known, so creatures sharing a type with it are.
#[test]
fn crown_of_vigor_host_phased_out_pumps_only_the_sharers() {
    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::Goblin);
    b.sacrifice_crown();
    b.p1_responds_at_host(b.slip);
    assert!(
        !b.runner.state().objects[&b.host].is_phased_in(),
        "reach: the enchanted creature phased out"
    );
    resolve_stack(&mut b.runner);
    assert_eq!(b.size(b.own_goblin), (3, 3), "the sharer is pumped");
    assert_eq!(b.size(b.bear), (2, 2));
    let affected = |id| {
        b.runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|effect| effect.affected == TargetFilter::SpecificObject { id })
    };
    assert!(affected(b.own_goblin), "reach: one effect per member");
    assert!(!affected(b.host), "none is on the phased-out creature");
}

/// A host with no creature types shares none (Nameless Race); a changeling
/// shares one with every creature that has any (CR 702.73a).
#[test]
fn crown_of_vigor_reads_the_hosts_creature_types() {
    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::NoCreatureTypes);
    b.sacrifice_crown();
    resolve_stack(&mut b.runner);
    assert_eq!(b.size(b.host), (3, 3), "the enchanted creature is pumped");
    for id in [b.own_goblin, b.their_goblin, b.bear] {
        assert_eq!(b.size(id), (2, 2), "nothing shares a type with it");
    }

    let mut b = crown_board("Crown of Vigor", CROWN_OF_VIGOR, CrownHost::Changeling);
    b.sacrifice_crown();
    resolve_stack(&mut b.runner);
    for id in [b.host, b.own_goblin, b.their_goblin, b.bear] {
        assert_eq!(b.size(id), (3, 3), "every creature type is shared");
    }
}

/// CR 613.3 + CR 608.2h: Amoeboid Changeling enchanted by Crown of Vigor is returned to
/// its owner's hand in response, after it has lost every creature type or not. "It" is
/// read as it last was on the battlefield. Returns the sizes of the Bear and the Goblin.
fn crown_of_vigor_with_a_bounced_amoeboid(loses_types: bool) -> [(i32, i32); 2] {
    let mut b = crown_board(
        "Crown of Vigor",
        CROWN_OF_VIGOR,
        CrownHost::AmoeboidChangeling,
    );
    b.sacrifice_crown();
    if loses_types {
        b.runner
            .act(GameAction::ActivateAbility {
                source_id: b.host,
                ability_index: 1,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Amoeboid Changeling's second ability is activated");
        b.runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Object(b.host)],
            })
            .expect("it targets itself");
        assert_eq!(b.runner.state().stack.len(), 2, "reach: on the stack");
        for _ in 0..4 {
            if b.runner.state().stack.len() == 1 {
                break;
            }
            b.runner.act(GameAction::PassPriority).expect("pass");
        }
    }
    assert_eq!(
        b.runner.state().stack.len(),
        1,
        "reach: the Crown's ability still waits"
    );
    assert_eq!(
        has_subtype(&b.runner, b.host, "Bear"),
        !loses_types,
        "reach: the enchanted creature's types"
    );
    b.p1_responds_at_host(b.unsummon);
    assert_eq!(
        b.runner.state().objects[&b.host].zone,
        Zone::Hand,
        "reach: the enchanted creature left"
    );
    resolve_stack(&mut b.runner);
    [b.size(b.bear), b.size(b.own_goblin)]
}

#[test]
fn crown_of_vigor_departed_changeling_that_lost_its_types_shares_none() {
    assert_eq!(
        crown_of_vigor_with_a_bounced_amoeboid(true),
        [(2, 2), (2, 2)]
    );
}

#[test]
fn crown_of_vigor_departed_changeling_shares_every_type() {
    assert_eq!(
        crown_of_vigor_with_a_bounced_amoeboid(false),
        [(3, 3), (3, 3)]
    );
}

/// CR 113.7a + CR 608.2h: Briar Shield, "Sacrifice this Aura: Enchanted creature
/// gets +3/+3 until end of turn."
#[test]
fn briar_shield_sacrificed_as_cost_pumps_its_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bystander = sc.add_creature(P0, "Goblin Raider", 2, 2).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Briar Shield", BRIAR_SHIELD);
    let mut runner = sc.build();
    attach(&mut runner, aura, host);
    activate_moving_source(
        &mut runner,
        aura,
        |e| matches!(e, Effect::PumpAll { .. }),
        Zone::Graveyard,
    );
    assert_eq!(size(&runner, host), (2, 2), "reach: no bonus while waiting");
    resolve_stack(&mut runner);
    assert_eq!(size(&runner, host), (5, 5));
    assert_eq!(size(&runner, bystander), (2, 2));
}

/// CR 400.7 + CR 608.2h: "{U}: Enchanted creature gains flying until end of
/// turn." with Pemmin's Aura flickered onto B in response: the ability's source
/// is the Aura as it was, on A. The filter-scan sibling of
/// `pemmins_aura_flickered_onto_another_creature_untaps_its_original_host`.
#[test]
fn pemmins_aura_flickered_onto_another_creature_gives_its_original_host_flying() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let a = sc.add_creature(P0, "Craw Wurm", 6, 4).id();
    let b = sc.add_creature(P0, "Hill Giant", 3, 3).id();
    let aura = aura_on_battlefield(&mut sc, P0, "Pemmin's Aura", PEMMINS_AURA);
    sc.with_mana_pool(P0, pool(1, 0));
    let mut runner = sc.build();
    attach(&mut runner, aura, a);
    let index = ability_index(&runner, aura, |e| matches!(e, Effect::GenericEffect { .. }));
    runner
        .act(GameAction::ActivateAbility {
            source_id: aura,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the flying ability is activated");
    assert_eq!(runner.state().stack.len(), 1, "reach: on the stack");
    blink(&mut runner, aura);
    attach(&mut runner, aura, b);
    resolve_stack(&mut runner);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(b)),
        "reach: the returned Aura enchants B"
    );
    assert!(runner.state().objects[&a].has_keyword(&Keyword::Flying));
    assert!(!runner.state().objects[&b].has_keyword(&Keyword::Flying));
}

/// What happens while Mantle of Leadership's trigger waits on the stack.
#[derive(Clone, Copy)]
enum MantleResponse {
    HostBlinked,
    MantleDestroyed,
}

/// Mantle of Leadership, "Whenever a creature enters, enchanted creature gets
/// +2/+2 until end of turn." on a 2/2; returns that creature's size after the
/// trigger resolves.
fn mantle_of_leadership_trigger(response: MantleResponse) -> (i32, i32) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mantle = aura_on_battlefield(&mut sc, P0, "Mantle of Leadership", MANTLE_OF_LEADERSHIP);
    let entrant = sc
        .add_creature_to_hand(P0, "Raging Goblin", 1, 1)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = sc.build();
    attach(&mut runner, mantle, host);
    let _ = runner.cast(entrant).commit();
    for _ in 0..8 {
        if trigger_on_stack(runner.state(), mantle) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        trigger_on_stack(runner.state(), mantle),
        "reach: the Mantle's trigger is on the stack"
    );
    match response {
        MantleResponse::HostBlinked => blink(&mut runner, host),
        MantleResponse::MantleDestroyed => {
            let mut events = Vec::new();
            engine::game::zones::move_to_zone(
                runner.state_mut(),
                mantle,
                Zone::Graveyard,
                &mut events,
            );
        }
    }
    resolve_stack(&mut runner);
    size(&runner, host)
}

/// CR 400.7: the creature blinked in response is not the one the Mantle was
/// attached to, although it has the same storage id.
#[test]
fn mantle_of_leadership_host_blinked_in_response_is_not_pumped() {
    assert_eq!(
        mantle_of_leadership_trigger(MantleResponse::HostBlinked),
        (2, 2)
    );
}

/// CR 113.7a + CR 608.2h: a Mantle destroyed in response still names its host.
#[test]
fn mantle_of_leadership_destroyed_in_response_still_pumps_its_host() {
    assert_eq!(
        mantle_of_leadership_trigger(MantleResponse::MantleDestroyed),
        (4, 4)
    );
}

/// CR 608.2h: Call to the Kindred, "a creature card that shares a creature type
/// with enchanted creature", with the enchanted Elf returned to hand while the
/// upkeep trigger waits: the Elf card is still offered, the Goblin is not.
#[test]
fn call_to_the_kindred_host_bounced_still_offers_a_sharing_card() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let host = sc
        .add_creature(P1, "Fyndhorn Elves", 1, 1)
        .with_subtypes(vec!["Elf", "Druid"])
        .id();
    let kindred = aura_on_battlefield(&mut sc, P1, "Call to the Kindred", CALL_TO_THE_KINDRED);
    let goblin = sc
        .add_creature_to_library_top(P1, "Raging Goblin", 1, 1)
        .with_subtypes(vec!["Goblin", "Berserker"])
        .id();
    let elf = sc
        .add_creature_to_library_top(P1, "Llanowar Elves", 1, 1)
        .with_subtypes(vec!["Elf", "Druid"])
        .id();
    let mut runner = sc.build();
    runner.state_mut().all_creature_types = ["Berserker", "Druid", "Elf", "Goblin"]
        .map(String::from)
        .to_vec();
    attach(&mut runner, kindred, host);
    enter_p1_upkeep(&mut runner);
    assert!(
        trigger_on_stack(runner.state(), kindred),
        "reach: the upkeep trigger is on the stack"
    );
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), host, Zone::Hand, &mut events);
    drive_until(&mut runner, kindred, true, |r| {
        matches!(r.state().waiting_for, WaitingFor::DigChoice { .. })
    });
    let WaitingFor::DigChoice {
        cards,
        selectable_cards,
        ..
    } = &runner.state().waiting_for
    else {
        unreachable!()
    };
    assert!(cards.contains(&goblin), "reach: the Goblin was looked at");
    assert_eq!(selectable_cards, &vec![elf]);
}

// --- "Sacrifice it" after an untargeted host instruction (Wings of Hubris) ---

fn is_wings_sacrifice_ability(effect: &Effect) -> bool {
    matches!(effect, Effect::GenericEffect { .. })
}

/// Pass from the current priority window into the next turn, through the end
/// step and its delayed triggers.
fn into_next_turn(runner: &mut GameRunner, watch: ObjectId) -> Watched {
    let turn = runner.state().turn_number;
    drive_until(runner, watch, false, |r| {
        r.state().turn_number > turn && stack_settled(r)
    })
}

/// Resolve Wings of Hubris's sacrifice ability, leaving its delayed trigger.
fn resolve_wings(runner: &mut GameRunner) {
    resolve_stack(runner);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach: the end-step trigger was created"
    );
}

/// Wings of Hubris attached to `controller`'s Grizzly Bears, with P0's Hill
/// Giant and P1's Runeclaw Bear beside it and the sacrifice ability resolved.
struct WingsBoard {
    runner: GameRunner,
    wings: ObjectId,
    host: ObjectId,
    giant: ObjectId,
    blocker: ObjectId,
}

fn wings_resolved_on_creature_of(controller: PlayerId) -> WingsBoard {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let host = sc.add_creature(controller, "Grizzly Bears", 2, 2).id();
    let giant = sc.add_creature(P0, "Hill Giant", 3, 3).id();
    let blocker = sc.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let wings = equipment_on_battlefield(&mut sc, "Wings of Hubris", WINGS_OF_HUBRIS);
    let mut runner = sc.build();
    attach(&mut runner, wings, host);
    activate_moving_source(
        &mut runner,
        wings,
        is_wings_sacrifice_ability,
        Zone::Graveyard,
    );
    resolve_wings(&mut runner);
    WingsBoard {
        runner,
        wings,
        host,
        giant,
        blocker,
    }
}

/// Wings of Hubris, "Sacrifice this Equipment: Equipped creature can't be
/// blocked this turn.": the equipped creature can't be blocked in combat and an
/// unequipped attacker can.
#[test]
fn wings_of_hubris_host_cant_be_blocked() {
    let mut b = wings_resolved_on_creature_of(P0);
    b.runner.advance_to_combat();
    b.runner
        .declare_attackers(&[
            (b.host, AttackTarget::Player(P1)),
            (b.giant, AttackTarget::Player(P1)),
        ])
        .expect("both attack");
    for _ in 0..8 {
        if matches!(
            b.runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        b.runner.act(GameAction::PassPriority).expect("pass");
    }
    assert!(
        b.runner.declare_blockers(&[(b.blocker, b.host)]).is_err(),
        "the equipped creature can't be blocked"
    );
    b.runner
        .declare_blockers(&[(b.blocker, b.giant)])
        .expect("the unequipped attacker can be blocked");
}

fn unblockable(runner: &GameRunner, id: ObjectId) -> bool {
    engine::game::combat::has_cant_be_blocked_static(runner.state(), id)
}

/// Wings of Hubris ruling: the ability makes a creature you don't control
/// unblockable too.
#[test]
fn wings_of_hubris_on_an_opponents_creature_makes_it_unblockable() {
    let b = wings_resolved_on_creature_of(P1);
    assert!(unblockable(&b.runner, b.host), "the equipped creature");
    for other in [b.giant, b.blocker] {
        assert!(!unblockable(&b.runner, other), "no other");
    }
}

fn has_subtype(runner: &GameRunner, id: ObjectId, subtype: &str) -> bool {
    let subtypes = &runner.state().objects[&id].card_types.subtypes;
    subtypes.iter().any(|s| s == subtype)
}

/// CR 113.7a + CR 608.2h: Sculpting Steel as a copy of Wings of Hubris is no
/// longer an Equipment in the graveyard, and "equipped creature" still means the
/// creature it was attached to, not every equipped creature.
#[test]
fn a_copy_of_wings_of_hubris_names_its_own_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = sc.add_creature(P0, "Hill Giant", 3, 3).id();
    let wings = equipment_on_battlefield(&mut sc, "Wings of Hubris", WINGS_OF_HUBRIS);
    let steel = sc
        .add_artifact_to_hand_from_oracle(P0, "Sculpting Steel", SCULPTING_STEEL)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = sc.build();
    attach(&mut runner, wings, giant);
    runner
        .cast(steel)
        .replacement_choice(0)
        .copy_target(wings)
        .resolve();
    attach(&mut runner, steel, bears);
    assert!(has_subtype(&runner, steel, "Equipment"), "reach: a copy");
    activate_moving_source(
        &mut runner,
        steel,
        is_wings_sacrifice_ability,
        Zone::Graveyard,
    );
    assert!(
        !has_subtype(&runner, steel, "Equipment"),
        "reach: Sculpting Steel again"
    );
    resolve_wings(&mut runner);
    assert!(unblockable(&runner, bears), "the copy's own host");
    assert!(!unblockable(&runner, giant), "not the other Wings' host");
}

/// CR 113.7a + CR 608.2h: the same for Copy Enchantment as a copy of Crown of
/// Vigor, whose host shares no creature type with the original Crown's.
#[test]
fn a_copy_of_crown_of_vigor_names_its_own_host() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let bears = sc
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let raider = sc
        .add_creature(P0, "Goblin Raider", 2, 2)
        .with_subtypes(vec!["Goblin", "Warrior"])
        .id();
    let crown = aura_on_battlefield(&mut sc, P0, "Crown of Vigor", CROWN_OF_VIGOR);
    let copy = sc
        .add_spell_to_hand(P0, "Copy Enchantment", false)
        .as_enchantment()
        .with_mana_cost(free_cost())
        .from_oracle_text(COPY_ENCHANTMENT)
        .id();
    let mut runner = sc.build();
    attach(&mut runner, crown, bears);
    runner.cast(copy).commit();
    for _ in 0..8 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::CopyTargetChoice { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(crown)),
            },
            WaitingFor::ReturnAsAuraTarget { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(raider)),
            },
            _ if runner.state().stack.is_empty() => break,
            _ => GameAction::PassPriority,
        };
        runner.act(action).expect("the answer is accepted");
    }
    assert_eq!(
        runner.state().objects[&copy].attached_to,
        Some(AttachTarget::Object(raider)),
        "reach: the copy enchants the Raider"
    );
    assert!(has_subtype(&runner, copy, "Aura"), "reach: a copy");
    activate_moving_source(
        &mut runner,
        copy,
        |e| matches!(e, Effect::PumpAll { .. }),
        Zone::Graveyard,
    );
    assert!(
        !has_subtype(&runner, copy, "Aura"),
        "reach: Copy Enchantment again"
    );
    resolve_stack(&mut runner);
    assert_eq!(size(&runner, raider), (3, 3), "the copy's own host");
    assert_eq!(
        size(&runner, bears),
        (3, 3),
        "only the original Crown's static bonus"
    );
}

/// CR 603.7c: "Sacrifice it at the beginning of the next end step." names the
/// equipped creature.
#[test]
fn wings_of_hubris_host_is_sacrificed_at_the_end_step() {
    let mut b = wings_resolved_on_creature_of(P0);
    into_next_turn(&mut b.runner, b.wings);
    let s = b.runner.state();
    assert_eq!(s.objects[&b.host].zone, Zone::Graveyard);
    assert_eq!(s.objects[&b.giant].zone, Zone::Battlefield);
}

/// CR 109.5 + CR 701.21a (Wings of Hubris ruling): you can't sacrifice a
/// creature you don't control, and its controller isn't told to.
#[test]
fn wings_of_hubris_on_an_opponents_creature_does_not_sacrifice_it() {
    let mut b = wings_resolved_on_creature_of(P1);
    into_next_turn(&mut b.runner, b.wings);
    let s = b.runner.state();
    assert!(
        s.delayed_triggers.is_empty(),
        "reach: the delayed trigger fired"
    );
    assert_eq!(s.objects[&b.host].zone, Zone::Battlefield, "not sacrificed");
    assert_eq!(s.objects[&b.host].controller, P1);
    assert_eq!(s.objects[&b.giant].zone, Zone::Battlefield);
}

/// Wings of Hubris ruling: a creature you control only "until end of turn" is
/// still yours during the end step, so it is sacrificed.
#[test]
fn wings_of_hubris_on_a_threatened_creature_sacrifices_it() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let host = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let threaten = sc
        .add_spell_to_hand_from_oracle(P0, "Threaten", false, THREATEN)
        .with_mana_cost(free_cost())
        .id();
    let wings = equipment_on_battlefield(&mut sc, "Wings of Hubris", WINGS_OF_HUBRIS);
    sc.with_mana_pool(P0, pool(0, 1));
    let mut runner = sc.build();
    runner.cast(threaten).target_object(host).resolve();
    assert_eq!(
        runner.state().objects[&host].controller,
        P0,
        "reach: P0 controls the creature"
    );
    equip_to(&mut runner, wings, host);
    activate_moving_source(
        &mut runner,
        wings,
        is_wings_sacrifice_ability,
        Zone::Graveyard,
    );
    resolve_wings(&mut runner);
    into_next_turn(&mut runner, wings);
    assert_eq!(runner.state().objects[&host].zone, Zone::Graveyard);
}

/// Advance to the end step with Wings of Hubris's delayed trigger on the stack
/// and P0, the active player, holding priority.
fn to_wings_trigger(runner: &mut GameRunner, wings: ObjectId) {
    drive_until(runner, wings, false, |r| trigger_on_stack(r.state(), wings));
    let s = runner.state();
    assert_eq!(s.phase, Phase::End, "reach: the end step");
    assert_eq!(s.stack.len(), 1, "reach: only the Wings trigger");
    assert!(
        matches!(s.waiting_for, WaitingFor::Priority { player } if player == P0),
        "reach: P0 may respond"
    );
}

/// CR 707.10 + CR 109.5 + CR 701.21a: P1 copies the end-step trigger with Return
/// the Favor. "Sacrifice it" tells each ability's own controller, so whichever
/// one doesn't control the equipped creature leaves it alone. The copy resolves
/// first.
#[test]
fn a_copied_wings_of_hubris_trigger_instructs_the_player_who_copied_it() {
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    for (controller, after_the_copy) in [(P0, Zone::Battlefield), (P1, Zone::Graveyard)] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let host = sc.add_creature(controller, "Grizzly Bears", 2, 2).id();
        let giant = sc.add_creature(P0, "Hill Giant", 3, 3).id();
        let bear = sc.add_creature(P1, "Runeclaw Bear", 2, 2).id();
        let wings = equipment_on_battlefield(&mut sc, "Wings of Hubris", WINGS_OF_HUBRIS);
        let favor = sc.add_real_card(P1, "Return the Favor", Zone::Hand, db);
        for _ in 0..3 {
            sc.add_basic_land(P1, ManaColor::Red);
        }
        let mut runner = sc.build();
        attach(&mut runner, wings, host);
        activate_moving_source(
            &mut runner,
            wings,
            is_wings_sacrifice_ability,
            Zone::Graveyard,
        );
        resolve_wings(&mut runner);
        to_wings_trigger(&mut runner, wings);
        let trigger = runner.state().stack[0].id;
        runner.act(GameAction::PassPriority).expect("P0 passes");
        runner
            .cast(favor)
            .modes(&[0])
            .target_object(trigger)
            .commit();
        runner.pass_both_players();
        let controllers: Vec<_> = runner
            .state()
            .stack
            .iter()
            .map(|entry| (entry.source_id, entry.controller))
            .collect();
        assert_eq!(
            controllers,
            [(wings, P0), (wings, P1)],
            "reach: P1's copy is above P0's trigger"
        );

        runner.pass_both_players();
        assert_eq!(runner.state().stack.len(), 1, "reach: the copy resolved");
        assert_eq!(
            runner.state().objects[&host].zone,
            after_the_copy,
            "{controller:?}'s creature after P1's copy"
        );

        runner.pass_both_players();
        assert!(runner.state().stack.is_empty(), "reach: both resolved");
        assert_eq!(runner.state().objects[&host].zone, Zone::Graveyard);
        for other in [giant, bear] {
            assert_eq!(runner.state().objects[&other].zone, Zone::Battlefield);
        }
    }
}

/// When the equipped creature leaves, relative to Wings of Hubris's ability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WingsHostGone {
    /// The creature came back, but Wings of Hubris stayed unattached.
    BlinkedBeforeActivation,
    BouncedInResponse,
    BlinkedInResponse,
    BlinkedBeforeTheEndStep,
    BlinkedWithTheTriggerOnTheStack,
}

/// P0 casts `spell` at `target` and resolves it, leaving the stack below it.
fn p0_responds(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let below = runner.state().stack.len();
    runner.cast(spell).target_object(target).commit();
    assert_eq!(runner.state().stack.len(), below + 1, "reach: it was cast");
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), below, "reach: only it resolved");
}

/// CR 400.7 + CR 603.7c: a creature that left is not the one to sacrifice. The
/// end-step trigger still goes on the stack, and as it resolves neither the
/// creature Cloudshift returned nor a bystander is sacrificed in its place.
#[test]
fn wings_of_hubris_does_nothing_once_its_host_is_gone() {
    for gone in [
        WingsHostGone::BlinkedBeforeActivation,
        WingsHostGone::BouncedInResponse,
        WingsHostGone::BlinkedInResponse,
        WingsHostGone::BlinkedBeforeTheEndStep,
        WingsHostGone::BlinkedWithTheTriggerOnTheStack,
    ] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        let host = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let bystander = sc.add_creature(P0, "Hill Giant", 3, 3).id();
        let wings = equipment_on_battlefield(&mut sc, "Wings of Hubris", WINGS_OF_HUBRIS);
        let (name, text, expected) = match gone {
            WingsHostGone::BouncedInResponse => ("Unsummon", UNSUMMON, Zone::Hand),
            _ => ("Cloudshift", CLOUDSHIFT, Zone::Battlefield),
        };
        let response = sc
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(free_cost())
            .id();
        let mut runner = sc.build();
        attach(&mut runner, wings, host);
        let equipped = runner.state().objects[&host].incarnation;

        if gone == WingsHostGone::BlinkedBeforeActivation {
            p0_responds(&mut runner, response, host);
            assert_eq!(
                runner.state().objects[&wings].attached_to,
                None,
                "reach: Wings of Hubris is unattached"
            );
        }
        activate_moving_source(
            &mut runner,
            wings,
            is_wings_sacrifice_ability,
            Zone::Graveyard,
        );
        if matches!(
            gone,
            WingsHostGone::BouncedInResponse | WingsHostGone::BlinkedInResponse
        ) {
            p0_responds(&mut runner, response, host);
        }
        resolve_wings(&mut runner);
        if gone == WingsHostGone::BlinkedBeforeTheEndStep {
            assert!(unblockable(&runner, host), "reach: the ability resolved");
            p0_responds(&mut runner, response, host);
        }
        to_wings_trigger(&mut runner, wings);
        if gone == WingsHostGone::BlinkedWithTheTriggerOnTheStack {
            p0_responds(&mut runner, response, host);
        }

        assert_ne!(
            runner.state().objects[&host].incarnation,
            equipped,
            "reach: {gone:?}: a new object"
        );
        assert_eq!(runner.state().objects[&host].zone, expected, "{gone:?}");
        for id in [host, bystander] {
            assert!(
                !unblockable(&runner, id),
                "{gone:?}: nothing is unblockable"
            );
        }
        assert!(
            trigger_on_stack(runner.state(), wings),
            "reach: {gone:?}: the trigger is about to resolve"
        );
        runner.pass_both_players();
        let s = runner.state();
        assert!(s.stack.is_empty(), "reach: {gone:?}: the trigger resolved");
        assert_eq!(s.objects[&host].zone, expected, "{gone:?}");
        assert_eq!(s.objects[&bystander].zone, Zone::Battlefield, "{gone:?}");
    }
}

/// Who controls Arms Race's artifact at the end step.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ArtifactController {
    You,
    /// P1, who took it with Ray of Command until end of turn.
    Opponent,
}

/// Arms Race, "{3}{R}: You may put an artifact card from your hand onto the
/// battlefield. That artifact gains haste. Sacrifice it at the beginning of the
/// next end step.", putting Ornithopter onto the battlefield. Returns
/// Ornithopter's zone next turn.
fn arms_race_ornithopter(controller: ArtifactController) -> Zone {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    sc.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let arms_race = sc
        .add_enchantment_from_oracle(P0, "Arms Race", ARMS_RACE)
        .id();
    let ornithopter = sc
        .add_creature_to_hand(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .id();
    let ray = sc
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND)
        .with_mana_cost(free_cost())
        .id();
    sc.with_mana_pool(P0, mana(ManaType::Red, 4));
    let mut runner = sc.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: arms_race,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Arms Race is activated");
    for _ in 0..12 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::EffectZoneChoice { .. } => GameAction::SelectCards {
                cards: vec![ornithopter],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("prompt accepts");
    }
    assert_eq!(
        runner.state().objects[&ornithopter].zone,
        Zone::Battlefield,
        "reach: Ornithopter was put onto the battlefield"
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach: the end-step trigger was created"
    );
    if controller == ArtifactController::Opponent {
        runner.act(GameAction::PassPriority).expect("P0 passes");
        p1_responds(&mut runner, ray, ornithopter);
        assert_eq!(
            runner.state().objects[&ornithopter].controller,
            P1,
            "reach: P1 controls it"
        );
    }
    into_next_turn(&mut runner, arms_race);
    runner.state().objects[&ornithopter].zone
}

#[test]
fn arms_race_sacrifices_the_artifact_it_put_in() {
    assert_eq!(
        arms_race_ornithopter(ArtifactController::You),
        Zone::Graveyard
    );
}

/// CR 109.5 + CR 701.21a (Arms Race ruling): "You sacrifice the artifact only if
/// you still control it at the beginning of the next end step." The opponent who
/// controls it is told nothing.
#[test]
fn arms_race_artifact_an_opponent_controls_is_not_sacrificed() {
    assert_eq!(
        arms_race_ornithopter(ArtifactController::Opponent),
        Zone::Battlefield
    );
}

/// Resistance Reunited, "Equipped creatures you control gain indestructible
/// until end of turn.": yours only, and only equipped ones.
#[test]
fn resistance_reunited_reaches_only_your_equipped_creatures() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    let equipped = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let unequipped = sc.add_creature(P0, "Hill Giant", 3, 3).id();
    let theirs = sc.add_creature(P1, "Goblin Raider", 2, 2).id();
    let cloak = equipment_on_battlefield(
        &mut sc,
        "Cloak of the Philosopher",
        CLOAK_OF_THE_PHILOSOPHER,
    );
    let greaves = equipment_on_battlefield(&mut sc, "Lightning Greaves", LIGHTNING_GREAVES);
    let spell = sc
        .add_spell_to_hand_from_oracle(P0, "Resistance Reunited", true, RESISTANCE_REUNITED)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = sc.build();
    attach(&mut runner, cloak, equipped);
    attach(&mut runner, greaves, theirs);
    runner.cast(spell).target_object(unequipped).resolve();
    assert_eq!(
        size(&runner, unequipped),
        (5, 5),
        "reach: the first sentence resolved"
    );
    let indestructible =
        |id: ObjectId| runner.state().objects[&id].has_keyword(&Keyword::Indestructible);
    assert!(indestructible(equipped), "your equipped creature");
    assert!(!indestructible(unequipped), "not your unequipped creature");
    assert!(!indestructible(theirs), "not an opponent's equipped one");
}

/// CR 611.2c: Hemlock Vial's "each equipped creature" is every equipped creature you
/// control. Bludgeon Brawl makes the Vial an Equipment, but the phrase doesn't name the
/// creature the Vial itself is attached to (CR 301.5f).
#[test]
fn hemlock_vial_as_an_equipment_reaches_every_equipped_creature() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])],
    );
    let equipped = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let unequipped = sc.add_creature(P0, "Hill Giant", 3, 3).id();
    let bonesplitter = equipment_on_battlefield(&mut sc, "Bonesplitter", BONESPLITTER);
    let vial = sc
        .add_artifact_from_oracle(P0, "Hemlock Vial", HEMLOCK_VIAL)
        .id();
    sc.add_enchantment_from_oracle(P0, "Bludgeon Brawl", BLUDGEON_BRAWL);
    let mut runner = sc.build();
    attach(&mut runner, bonesplitter, equipped);
    engine::game::layers::evaluate_layers(runner.state_mut());
    assert!(
        has_subtype(&runner, vial, "Equipment"),
        "reach: Bludgeon Brawl"
    );
    activate_moving_source(
        &mut runner,
        vial,
        |e| matches!(e, Effect::GenericEffect { .. }),
        Zone::Graveyard,
    );
    resolve_stack(&mut runner);
    let deathtouch = |id: ObjectId| runner.state().objects[&id].has_keyword(&Keyword::Deathtouch);
    assert!(deathtouch(equipped), "the Bears wearing Bonesplitter");
    assert!(!deathtouch(unequipped), "not an unequipped creature");
}

/// CR 303.4b: without a quantifier, Genju of the Cedars' "Enchanted Forest" is the Forest
/// it is attached to, not every enchanted Forest.
#[test]
fn genju_of_the_cedars_animates_only_its_own_forest() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, pool(0, 2));
    let forests = [0, 1].map(|_| sc.add_basic_land(P0, ManaColor::Green));
    let genjus = [0, 1]
        .map(|_| aura_on_battlefield(&mut sc, P0, "Genju of the Cedars", GENJU_OF_THE_CEDARS));
    let mut runner = sc.build();
    for (genju, forest) in genjus.into_iter().zip(forests) {
        attach(&mut runner, genju, forest);
    }
    runner.activate(genjus[0], 0).resolve();
    let animated = forests.map(|forest| {
        runner.state().objects[&forest]
            .card_types
            .core_types
            .contains(&CoreType::Creature)
    });
    assert_eq!(animated, [true, false]);
}
