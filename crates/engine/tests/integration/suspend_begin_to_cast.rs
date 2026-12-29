//! CR 702.62a + CR 702.62c: suspend's hand restriction checks whether the cast could begin.
//! `assert_suspend` checks the offer, enforcement and the restriction alone.

use engine::ai_support::{
    activation_block_reasons, candidate_actions, legal_actions, witness_payment_continuation,
    witness_payment_continuations, PaymentContinuationBatchStatus,
    PaymentContinuationIndeterminate,
};
use engine::game::casting::can_cast_object_now;
use engine::game::keywords::effective_sneak_cost;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::restrictions::{
    ability_confined_to_sorcery_timing, check_activation_restrictions,
    spell_confined_to_sorcery_timing,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, ManaChoice, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, SuspendCount};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const GREATER_GARGADON: &str = "Suspend 10—{R}\nSacrifice an artifact, creature, or land: Remove a time counter from this card. Activate only if this card is suspended.";
const SUSPENDED_SENTENCE: &str = "Destroy target creature an opponent controls. That player loses 3 life. Exile Suspended Sentence with three time counters on it.\nSuspend 3—{1}{B} (Rather than cast this card from your hand, you may pay {1}{B} and exile it with three time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost.)";
const RIFT_BOLT: &str = "Rift Bolt deals 3 damage to any target.\nSuspend 1—{R} (Rather than cast this card from your hand, you may pay {R} and exile it with a time counter on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost.)";
const ANCESTRAL_VISION: &str = "Suspend 4—{U} (Rather than cast this card from your hand, pay {U} and exile it with four time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost.)\nTarget player draws three cards.";
const NANTUKO_SHAMAN: &str = "When this creature enters, if you control no tapped lands, draw a card.\nSuspend 1—{2}{G}{G} (Rather than cast this card from your hand, you may pay {2}{G}{G} and exile it with a time counter on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost. It has haste.)";
const ITH_HIGH_ARCANIST: &str = "Vigilance\n{T}: Untap target attacking creature. Prevent all combat damage that would be dealt to and dealt by that creature this turn.\nSuspend 4—{W}{U}";
const LOTUS_BLOOM: &str = "Suspend 3—{0} (Rather than cast this card from your hand, pay {0} and exile it with three time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost.)\n{T}, Sacrifice this artifact: Add three mana of any one color.";
const SEVENTEEN_YEAR_CICADAS: &str = "Create ten 1/1 white Insect creature tokens with flying. Exile 17-Year Cicadas with seventeen time counters on it.\nSuspend 17 — {0} (Rather than cast this card from your hand, you may pay {0} and exile it with seventeen time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost.)\nWhenever you cast a spell, if this card is suspended, remove a time counter from it.";
const AEON_CHRONICLER: &str = "Aeon Chronicler's power and toughness are each equal to the number of cards in your hand.\nSuspend X—{X}{3}{U}. X can't be 0.\nWhenever a time counter is removed from this card while it's exiled, draw a card.";
const BENALISH_COMMANDER: &str = "Benalish Commander's power and toughness are each equal to the number of Soldiers you control.\nSuspend X—{X}{W}{W}. X can't be 0.\nWhenever a time counter is removed from this card while it's exiled, create a 1/1 white Soldier creature token.";
const DETRITIVORE: &str = "Detritivore's power and toughness are each equal to the number of nonbasic land cards in your opponents' graveyards.\nSuspend X—{X}{3}{R}. X can't be 0. (Rather than cast this card from your hand, you may pay {X}{3}{R} and exile it with X time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost. It has haste.)\nWhenever a time counter is removed from this card while it's exiled, destroy target nonbasic land.";
const FUNGAL_BEHEMOTH: &str = "Fungal Behemoth's power and toughness are each equal to the number of +1/+1 counters on creatures you control.\nSuspend X—{X}{G}{G}. X can't be 0. (Rather than cast this card from your hand, you may pay {X}{G}{G} and exile it with X time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost. It has haste.)\nWhenever a time counter is removed from this card while it's exiled, you may put a +1/+1 counter on target creature.";
const ROILING_HORROR: &str = "Roiling Horror's power and toughness are each equal to your life total minus the life total of an opponent with the most life.\nSuspend X—{X}{B}{B}{B}. X can't be 0. (Rather than cast this card from your hand, you may pay {X}{B}{B}{B} and exile it with X time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost. It has haste.)\nWhenever a time counter is removed from this card while it's exiled, target player loses 1 life and you gain 1 life.";
const LAIR_OF_THE_HYDRA: &str = "If you control two or more other lands, this land enters tapped.\n{T}: Add {G}.\n{X}{G}: Until end of turn, this land becomes an X/X green Hydra creature. It's still a land. X can't be 0.";
const ZIRDA_THE_DAWNWAKER: &str = "Companion — Each permanent card in your starting deck has an activated ability. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nAbilities you activate that aren't mana abilities cost {2} less to activate. This effect can't reduce the mana in that cost to less than one mana.\n{1}, {T}: Target creature can't block this turn.";
const ROSHEEN_MEANDERER: &str =
    "{T}: Add {C}{C}{C}{C}. Spend this mana only on costs that contain {X}.";
const SIMIAN_SPIRIT_GUIDE: &str = "Exile this card from your hand: Add {R}.";
const THE_FACE_OF_BOE: &str = "{T}: You may cast a spell with suspend from your hand. If you do, pay its suspend cost rather than its mana cost. Activate only as a sorcery.";
const SPHERE_OF_RESISTANCE: &str = "Spells cost {1} more to cast.";
const OMNISPELL_ADEPT: &str = "{2}{U}, {T}: You may cast an instant or sorcery spell from your hand without paying its mana cost.";
const SRAMS_EXPERTISE: &str = "Create three 1/1 colorless Servo artifact creature tokens.\nYou may cast a spell with mana value 3 or less from your hand without paying its mana cost.";
const FOUNDRY_INSPECTOR: &str = "Artifact spells you cast cost {1} less to cast.";
const SOMBERWALD_SAGE: &str =
    "{T}: Add three mana of any one color. Spend this mana only to cast creature spells.";
const INSPIRING_STATUARY: &str = "Nonartifact spells you cast have improvise. (Your artifacts can help cast those spells. Each artifact you tap after you're done activating mana abilities pays for {1}.)";
const STEEL_GOLEM: &str = "You can't cast creature spells.";
const MEDDLING_MAGE: &str = "As this creature enters, choose a nonland card name.\nSpells with the chosen name can't be cast.";
const RULE_OF_LAW: &str = "Each player can't cast more than one spell each turn.";
const SILENCE: &str = "Your opponents can't cast spells this turn.";
const MEMORY_VESSEL: &str = "{T}, Exile this artifact: Each player exiles the top seven cards of their library. Until your next turn, players may play cards they exiled this way, and they can't play cards from their hand. Activate only as a sorcery.";
const TEFERI_TIME_RAVELER: &str = "Each opponent can cast spells only any time they could cast a sorcery.\n[+1]: Until your next turn, you may cast sorcery spells as though they had flash.\n[−3]: Return up to one target artifact, creature, or enchantment to its owner's hand. Draw a card.";
const TEFERI_MAGE_OF_ZHALFIR: &str = "Flash\nCreature cards you own that aren't on the battlefield have flash.\nEach opponent can cast spells only any time they could cast a sorcery.";
const CITY_OF_SOLITUDE: &str =
    "Players can cast spells and activate abilities only during their own turns.";
const SUDDEN_SHOCK: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nSudden Shock deals 2 damage to any target.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const LEYLINE_OF_ANTICIPATION: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou may cast spells as though they had flash.";
const QUICKEN: &str = "The next sorcery spell you cast this turn can be cast as though it had flash. (It can be cast any time you could cast an instant.)\nDraw a card.";
const PRIMAL_PRAYERS: &str = "When this enchantment enters, you get {E}{E} (two energy counters).\nYou may cast creature spells with mana value 3 or less by paying {E} rather than paying their mana costs. If you cast a spell this way, you may cast it as though it had flash.";
const FIST_OF_SUNS: &str =
    "You may pay {W}{U}{B}{R}{G} rather than pay the mana cost for spells you cast.";
const BOBBY_ANOTHER_DWARF: &str = "Dwarf creature cards, legendary creature cards, and Equipment cards in your hand have sneak {2}. (You may cast a spell for its sneak cost if you also return an unblocked attacker you control to hand during the declare blockers step. Creatures with sneak enter tapped and attacking.)\nWhen an Equipment you control sneaks in, attach it to a creature you control.";
const THINK_TWICE: &str = "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const GRAFDIGGERS_CAGE: &str = "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.";
const AVATARS_WRATH: &str = "Choose up to one target creature, then airbend all other creatures. (Exile them. While each one is exiled, its owner may cast it for {2} rather than its mana cost.)\nUntil your next turn, your opponents can't cast spells from anywhere other than their hands.\nExile Avatar's Wrath.";
const PITHING_NEEDLE: &str = "As this artifact enters, choose a card name.\nActivated abilities of sources with the chosen name can't be activated unless they're mana abilities.";

fn creature_card(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    (power, toughness): (i32, i32),
    cost: &str,
    text: &str,
) -> ObjectId {
    s.add_creature_to_hand(player, name, power, toughness)
        .from_oracle_text_with_keywords(&["Suspend"], text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn gargadon(s: &mut GameScenario) -> ObjectId {
    creature_card(
        s,
        P0,
        "Greater Gargadon",
        (9, 7),
        "{9}{R}",
        GREATER_GARGADON,
    )
}

fn shaman(s: &mut GameScenario) -> ObjectId {
    creature_card(s, P0, "Nantuko Shaman", (3, 2), "{2}{G}", NANTUKO_SHAMAN)
}

fn ith(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_to_hand(player, "Ith, High Arcanist", 3, 5)
        .as_legendary()
        .from_oracle_text_with_keywords(&["Suspend", "Vigilance"], ITH_HIGH_ARCANIST)
        .with_mana_cost(parse_mtgjson_mana_cost("{5}{W}{U}"))
        .id()
}

fn spell(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    cost: &str,
    text: &str,
) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn sentence(s: &mut GameScenario) -> ObjectId {
    spell(
        s,
        P0,
        "Suspended Sentence",
        true,
        "{3}{B}",
        SUSPENDED_SENTENCE,
    )
}

fn rift_bolt(s: &mut GameScenario) -> ObjectId {
    spell(s, P0, "Rift Bolt", false, "{2}{R}", RIFT_BOLT)
}

fn leyline(s: &mut GameScenario, player: PlayerId) {
    s.add_enchantment_from_oracle(player, "Leyline of Anticipation", LEYLINE_OF_ANTICIPATION);
}

fn steel_golem(s: &mut GameScenario) {
    s.add_creature(P0, "Steel Golem", 3, 4)
        .as_artifact_creature()
        .from_oracle_text(STEEL_GOLEM);
}

fn zhalfir(s: &mut GameScenario, player: PlayerId) {
    s.add_creature(player, "Teferi, Mage of Zhalfir", 3, 4)
        .as_legendary()
        .from_oracle_text(TEFERI_MAGE_OF_ZHALFIR);
}

fn bobby(s: &mut GameScenario, player: PlayerId) {
    s.add_creature(player, "Bobby, Another Dwarf", 3, 3)
        .as_legendary()
        .from_oracle_text(BOBBY_ANOTHER_DWARF);
}

/// P0's precombat main; three of each basic land and eight library cards for each player.
fn board<T>(setup: impl FnOnce(&mut GameScenario) -> T) -> (GameRunner, T) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for color in ManaColor::ALL {
            for _ in 0..3 {
                s.add_basic_land(player, color);
            }
        }
        s.with_library_top(player, &["Wastes"; 8]);
    }
    let ids = setup(&mut s);
    let mut r = s.build();
    window(&mut r, P0, Phase::PreCombatMain);
    (r, ids)
}

/// `active`'s turn, `phase`, empty stack, P0 to act.
fn window(r: &mut GameRunner, active: PlayerId, phase: Phase) {
    let state = r.state_mut();
    assert!(state.stack.is_empty(), "window has an empty stack");
    state.active_player = active;
    state.phase = phase;
    give_priority(r, P0);
}

fn give_priority(r: &mut GameRunner, player: PlayerId) {
    let state = r.state_mut();
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
    state.layers_dirty.mark_full();
    evaluate_layers(state);
}

fn suspend_index(r: &GameRunner, card: ObjectId) -> Option<usize> {
    r.state().objects[&card]
        .abilities
        .iter()
        .position(|a| a.activation_zone == Some(Zone::Hand))
}

fn suspend_action(r: &GameRunner, card: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: card,
        ability_index: suspend_index(r, card).expect("suspend's hand ability"),
        payment_mode: CastPaymentMode::Auto,
    }
}

/// Suspends `card` on a copy of the game: `None` when refused.
fn suspended(r: &GameRunner, card: ObjectId) -> Option<GameRunner> {
    let mut copy = GameRunner::from_state(r.state().clone());
    let accepted = copy.act(suspend_action(r, card)).is_ok();
    let object = &copy.state().objects[&card];
    assert_eq!(object.zone, if accepted { Zone::Exile } else { Zone::Hand });
    assert_eq!(copy.state().stack, r.state().stack);
    if accepted {
        assert!(!object.face_down);
        assert!(object.counters(Reader::Outside)[&CounterType::Time] > 0);
    }
    accepted.then_some(copy)
}

fn restriction_alone(r: &GameRunner, player: PlayerId, card: ObjectId) -> bool {
    let index = suspend_index(r, card).expect("suspend's hand ability");
    let restrictions = &r.state().objects[&card].abilities[index].activation_restrictions;
    check_activation_restrictions(r.state(), player, card, index, restrictions).is_ok()
}

/// Offered, accepted, and legal by the restriction alone.
fn readings(r: &GameRunner, card: ObjectId) -> [bool; 3] {
    [
        legal_actions(r.state()).contains(&suspend_action(r, card)),
        suspended(r, card).is_some(),
        restriction_alone(r, P0, card),
    ]
}

#[track_caller]
fn assert_suspend(r: &GameRunner, card: ObjectId, expected: bool) {
    assert_eq!(
        readings(r, card),
        [expected; 3],
        "offered, accepted, restriction"
    );
}

fn name_card(r: &mut GameRunner, permanent: ObjectId, name: &str) {
    let obj = r.state_mut().objects.get_mut(&permanent).unwrap();
    obj.chosen_attributes = vec![ChosenAttribute::CardName(name.into())];
    give_priority(r, P0);
}

fn tap_lands_except(r: &mut GameRunner, kept: Option<ObjectId>) {
    for (id, obj) in r.state_mut().objects.iter_mut() {
        if obj.card_types.core_types.contains(&CoreType::Land) && Some(*id) != kept {
            obj.tapped = true;
        }
    }
}

#[test]
fn l1_prohibited_card_type() {
    let (r, (gargadon, rift_bolt)) = board(|s| {
        steel_golem(s);
        (gargadon(s), rift_bolt(s))
    });
    assert_suspend(&r, gargadon, false);
    assert_suspend(&r, rift_bolt, true);
}

#[test]
fn l2_prohibited_name() {
    let (mut r, (mage, gargadon)) = board(|s| {
        let mage = s
            .add_creature_from_oracle(P1, "Meddling Mage", 2, 2, MEDDLING_MAGE)
            .id();
        (mage, gargadon(s))
    });
    name_card(&mut r, mage, "Rift Bolt");
    assert_suspend(&r, gargadon, true);
    name_card(&mut r, mage, "Greater Gargadon");
    assert_suspend(&r, gargadon, false);
}

#[test]
fn l3_cast_limit() {
    let (mut r, (memnite, gargadon)) = board(|s| {
        s.add_enchantment_from_oracle(P1, "Rule of Law", RULE_OF_LAW);
        let memnite = s
            .add_creature_to_hand(P0, "Memnite", 1, 1)
            .as_artifact_creature()
            .with_mana_cost(parse_mtgjson_mana_cost("{0}"))
            .id();
        (memnite, gargadon(s))
    });
    assert_suspend(&r, gargadon, true);
    r.cast(memnite)
        .resolve()
        .assert_zone(&[memnite], Zone::Battlefield);
    window(&mut r, P0, Phase::PreCombatMain);
    assert_suspend(&r, gargadon, false);
}

#[test]
fn l4_temporary_ban() {
    for (caster, expected) in [(P1, false), (P0, true)] {
        let (mut r, (silence, gargadon, sentence)) = board(|s| {
            let silence = spell(s, caster, "Silence", true, "{W}", SILENCE);
            (silence, gargadon(s), sentence(s))
        });
        assert_suspend(&r, gargadon, true);
        assert_suspend(&r, sentence, true);
        give_priority(&mut r, caster);
        r.cast(silence)
            .resolve()
            .assert_zone(&[silence], Zone::Graveyard);
        window(&mut r, P0, Phase::PreCombatMain);
        assert_suspend(&r, gargadon, expected);
        assert_suspend(&r, sentence, expected);
    }
}

#[test]
fn l5_no_play_from_hand() {
    let (mut r, (vessel, gargadon)) = board(|s| {
        let vessel = s
            .add_artifact_from_oracle(P0, "Memory Vessel", MEMORY_VESSEL)
            .id();
        (vessel, gargadon(s))
    });
    assert_suspend(&r, gargadon, true);
    r.activate(vessel, 0).resolve();
    window(&mut r, P0, Phase::PreCombatMain);
    assert_eq!(r.state().objects[&vessel].zone, Zone::Exile);
    assert_suspend(&r, gargadon, false);
}

#[test]
fn l6_sorcery_speed_lock() {
    let raveler = |s: &mut GameScenario, player| {
        s.add_planeswalker_from_oracle(
            player,
            "Teferi, Time Raveler",
            "Teferi",
            4,
            TEFERI_TIME_RAVELER,
        );
    };
    let locks: [fn(&mut GameScenario, PlayerId); 2] = [raveler, zhalfir];
    for lock in locks {
        let (mut r, sentence) = board(|s| {
            lock(s, P1);
            sentence(s)
        });
        assert_suspend(&r, sentence, true);
        window(&mut r, P0, Phase::Upkeep);
        assert_suspend(&r, sentence, false);
    }
}

#[test]
fn l7_own_turn_only() {
    let (mut r, sentence) = board(|s| {
        s.add_enchantment_from_oracle(P1, "City of Solitude", CITY_OF_SOLITUDE);
        sentence(s)
    });
    window(&mut r, P0, Phase::Upkeep);
    assert_suspend(&r, sentence, true);
    window(&mut r, P1, Phase::Upkeep);
    assert_suspend(&r, sentence, false);
}

/// CR 805.4a + CR 805.5a: Dosan permits the active team's nonrepresentative to suspend.
#[test]
fn l7_dosan_shared_team_turn() {
    let opponent = PlayerId(2);
    for (actor, dosan, expected) in [
        (P1, false, true),
        (opponent, false, true),
        (opponent, true, false),
        (P1, true, true),
    ] {
        let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        s.at_phase(Phase::PreCombatMain);
        if dosan {
            s.add_creature(P0, "Dosan the Falling Leaf", 2, 2)
                .as_legendary()
                .from_oracle_text("Players can cast spells only during their own turns.");
        }
        leyline(&mut s, actor);
        s.add_basic_land(actor, ManaColor::Red);
        let card = creature_card(
            &mut s,
            actor,
            "Greater Gargadon",
            (9, 7),
            "{9}{R}",
            GREATER_GARGADON,
        );
        let mut r = s.build();
        evaluate_layers(r.state_mut());
        if actor == opponent {
            r.pass_holding_team().unwrap();
        }
        assert_eq!(r.state().active_player, P0);
        let holder = if actor == opponent { opponent } else { P0 };
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == holder)
        );
        let action = suspend_action(&r, card);
        let offered = engine::ai_support::legal_actions_for_viewer(r.state(), actor)
            .0
            .contains(&action);
        let result = engine::game::engine::apply(r.state_mut(), actor, action);
        assert_eq!(
            (offered, result.is_ok()),
            (expected, expected),
            "actor {actor:?}, Dosan {dosan}, result {result:?}"
        );
        assert_eq!(
            r.state().objects[&card].zone,
            if expected { Zone::Exile } else { Zone::Hand }
        );
    }
}

/// CR 702.61a: in P1's main phase, P0 responds to Sudden Shock (refused) or Giant Growth.
#[test]
fn l8_split_second() {
    for split_second in [true, false] {
        for teferi in [true, false] {
            let (mut r, (shock, growth, bear, gargadon, sentence)) = board(|s| {
                if teferi {
                    zhalfir(s, P0);
                }
                let shock = s
                    .add_spell_to_hand(P1, "Sudden Shock", true)
                    .from_oracle_text_with_keywords(&["Split second"], SUDDEN_SHOCK)
                    .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
                    .id();
                let growth = spell(s, P1, "Giant Growth", true, "{G}", GIANT_GROWTH);
                let bear = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
                (shock, growth, bear, gargadon(s), sentence(s))
            });
            window(&mut r, P1, Phase::PreCombatMain);
            give_priority(&mut r, P1);
            if split_second {
                r.cast(shock).target_player(P0).commit();
            } else {
                r.cast(growth).target_object(bear).commit();
            }
            r.act(GameAction::PassPriority).unwrap();
            assert_eq!(r.state().stack.len(), 1);
            assert!(matches!(
                r.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            assert_suspend(&r, sentence, !split_second);
            assert_suspend(&r, gargadon, teferi && !split_second);
        }
    }
}

/// CR 109.5: "you" on Leyline of Anticipation is its controller.
#[test]
fn t1_as_though_it_had_flash() {
    for (controller, expected) in [(Some(P0), true), (Some(P1), false), (None, false)] {
        let (mut r, gargadon) = board(|s| {
            if let Some(controller) = controller {
                leyline(s, controller);
            }
            gargadon(s)
        });
        for active in [P0, P1] {
            window(&mut r, active, Phase::Upkeep);
            assert_suspend(&r, gargadon, expected);
        }
    }
}

#[test]
fn t2_granted_flash() {
    let (mut r, (gargadon, rift_bolt)) = board(|s| {
        zhalfir(s, P0);
        (gargadon(s), rift_bolt(s))
    });
    window(&mut r, P1, Phase::Upkeep);
    assert_suspend(&r, gargadon, true);
    assert_suspend(&r, rift_bolt, false);
}

/// CR 116.2f: suspending is a special action and leaves Quicken's permission available.
#[test]
fn t3_next_spell() {
    let (mut r, (quicken, gargadon, rift_bolt)) = board(|s| {
        let quicken = spell(s, P0, "Quicken", true, "{U}", QUICKEN);
        (quicken, gargadon(s), rift_bolt(s))
    });
    window(&mut r, P1, Phase::Upkeep);
    assert_suspend(&r, rift_bolt, false);
    r.cast(quicken)
        .resolve()
        .assert_zone(&[quicken], Zone::Graveyard);
    window(&mut r, P1, Phase::Upkeep);
    assert_suspend(&r, gargadon, false);
    assert_suspend(&r, rift_bolt, true);
    let after = suspended(&r, rift_bolt).unwrap();
    assert_eq!(after.state().pending_next_spell_modifiers.len(), 1);
}

/// CR 601.3c: Primal Prayers' cost needn't be payable, nor be the grant this cast would apply.
#[test]
fn t4_unpaid_alternative_cost() {
    let primal_prayers = |controller, fist_of_suns: bool, energy| {
        let (mut r, ids) = board(|s| {
            if fist_of_suns {
                s.add_artifact_from_oracle(P0, "Fist of Suns", FIST_OF_SUNS);
            }
            s.add_enchantment_from_oracle(controller, "Primal Prayers", PRIMAL_PRAYERS);
            (shaman(s), gargadon(s))
        });
        r.state_mut().players[0].energy = energy;
        window(&mut r, P1, Phase::Upkeep);
        (r, ids)
    };
    for (controller, fist_of_suns, energy) in [
        (P0, false, 0),
        (P0, false, 1),
        (P0, true, 1),
        (P1, false, 1),
    ] {
        let (r, (shaman, gargadon)) = primal_prayers(controller, fist_of_suns, energy);
        assert_suspend(&r, shaman, controller == P0);
        assert_suspend(&r, gargadon, false);
    }
}

/// CR 702.190a: sneak opens a cast in your declare blockers step only.
#[test]
fn t5_sneak_window() {
    let (mut r, (ith, gargadon)) = board(|s| {
        bobby(s, P0);
        (ith(s, P0), gargadon(s))
    });
    assert!(effective_sneak_cost(r.state(), ith).is_some());
    for (active, phase, expected) in [
        (P0, Phase::DeclareBlockers, true),
        (P0, Phase::Upkeep, false),
        (P1, Phase::DeclareBlockers, false),
    ] {
        window(&mut r, active, phase);
        assert_suspend(&r, ith, expected);
        assert_suspend(&r, gargadon, false);
    }
}

/// CR 805.4 + CR 805.4a: the step is "yours" for both members of the active team, and for no opponent.
#[test]
fn t5_sneak_window_on_a_shared_team_turn() {
    for (player, expected) in [(P1, true), (PlayerId(2), false)] {
        let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        s.at_phase(Phase::DeclareBlockers);
        bobby(&mut s, player);
        let ith = ith(&mut s, player);
        let mut r = s.build();
        r.state_mut().active_player = P0;
        give_priority(&mut r, player);
        assert!(effective_sneak_cost(r.state(), ith).is_some());
        assert_eq!(restriction_alone(&r, player, ith), expected);
    }
}

#[test]
fn t6_timing_query_reads_flash_routes_and_no_prohibitions() {
    let confined = |r: &GameRunner, card| {
        ability_confined_to_sorcery_timing(r.state(), P0, card, suspend_index(r, card).unwrap())
    };
    for (flash, golem) in [(false, false), (true, false), (true, true)] {
        let (r, gargadon) = board(|s| {
            if flash {
                leyline(s, P0);
            }
            if golem {
                steel_golem(s);
            }
            gargadon(s)
        });
        assert_eq!(confined(&r, gargadon), !flash);
    }
    let (mut r, ith) = board(|s| {
        bobby(s, P0);
        ith(s, P0)
    });
    window(&mut r, P0, Phase::Upkeep);
    assert!(confined(&r, ith));
    assert!(!spell_confined_to_sorcery_timing(r.state(), P0, ith));
}

/// CR 601.2 + CR 118.6: choosing targets and paying costs come after a cast begins.
#[test]
fn c1_completing_the_cast_is_irrelevant() {
    let (mut r, (mountain, vision, sentence, gargadon)) = board(|s| {
        let mountain = s.add_basic_land(P0, ManaColor::Red);
        let vision = s
            .add_spell_to_hand_from_oracle(P0, "Ancestral Vision", false, ANCESTRAL_VISION)
            .with_mana_cost(ManaCost::NoCost)
            .id();
        (mountain, vision, sentence(s), gargadon(s))
    });
    for card in [vision, sentence] {
        assert!(!can_cast_object_now(r.state(), P0, card));
        assert_suspend(&r, card, true);
    }
    tap_lands_except(&mut r, Some(mountain));
    assert!(!can_cast_object_now(r.state(), P0, gargadon));
    assert_suspend(&r, gargadon, true);
}

/// CR 702.62c: a prohibited suspend isn't shown as merely unaffordable.
#[test]
fn d1_block_reasons() {
    for golem in [false, true] {
        let (mut r, gargadon) = board(|s| {
            if golem {
                steel_golem(s);
            }
            gargadon(s)
        });
        tap_lands_except(&mut r, None);
        let blocked = activation_block_reasons(r.state());
        assert_eq!(blocked.contains_key(&gargadon), !golem);
    }
}

/// CR 107.3d: every printed "Suspend X" card, its mana cost and its suspend cost's mana
/// other than {X}.
const SUSPEND_X_CARDS: [(&str, &str, &str, u32); 5] = [
    ("Aeon Chronicler", "{3}{U}{U}", AEON_CHRONICLER, 4),
    ("Benalish Commander", "{3}{W}", BENALISH_COMMANDER, 2),
    ("Detritivore", "{2}{R}{R}", DETRITIVORE, 4),
    ("Fungal Behemoth", "{3}{G}", FUNGAL_BEHEMOTH, 2),
    ("Roiling Horror", "{3}{B}{B}", ROILING_HORROR, 3),
];

fn detritivore(s: &mut GameScenario) -> ObjectId {
    creature_card(s, P0, "Detritivore", (0, 0), "{2}{R}{R}", DETRITIVORE)
}

/// Detritivore in hand beside `mountains` Mountains, and whatever `setup` adds.
fn detritivore_board<T>(
    mountains: usize,
    setup: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, ObjectId, Vec<ObjectId>, T) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        s.with_library_top(player, &["Wastes"; 8]);
    }
    let lands = (0..mountains)
        .map(|_| s.add_basic_land(P0, ManaColor::Red))
        .collect();
    let extra = setup(&mut s);
    let card = detritivore(&mut s);
    let mut r = s.build();
    window(&mut r, P0, Phase::PreCombatMain);
    (r, card, lands, extra)
}

/// The legal range of the X choice `P0` faces.
fn x_range(r: &GameRunner) -> (u32, u32) {
    match r.state().waiting_for {
        WaitingFor::ChooseXValue {
            player: P0,
            min,
            max,
            ..
        } => (min, max),
        ref other => panic!("expected the X choice, got {other:?}"),
    }
}

fn tapped_lands(r: &GameRunner) -> usize {
    r.state()
        .objects
        .values()
        .filter(|obj| obj.tapped && obj.card_types.core_types.contains(&CoreType::Land))
        .count()
}

fn time_counters(r: &GameRunner, card: ObjectId) -> u32 {
    r.state().objects[&card]
        .counters(Reader::Outside)
        .get(&CounterType::Time)
        .copied()
        .unwrap_or(0)
}

/// CR 107.3d + CR 702.62a: the player suspending the card chooses X just before paying,
/// X can't be 0, and the card is exiled with X time counters without using the stack.
#[test]
fn x1_suspend_x_pays_and_places_the_chosen_x() {
    for (name, cost, text, fixed_mana) in SUSPEND_X_CARDS {
        let (mut r, card) = board(|s| creature_card(s, P0, name, (0, 0), cost, text));
        assert!(
            r.state().objects[&card].keywords.iter().any(|k| matches!(
                k,
                Keyword::Suspend {
                    count: SuspendCount::X { min: 1 },
                    ..
                }
            )),
            "{name}"
        );
        let action = suspend_action(&r, card);
        assert!(legal_actions(r.state()).contains(&action), "{name}");
        r.act(action).expect("suspend X begins");
        assert_eq!(x_range(&r).0, 1, "{name}");
        assert_eq!(r.state().objects[&card].zone, Zone::Hand, "{name}");
        assert_eq!(tapped_lands(&r), 0, "{name}");

        assert!(r.act(GameAction::ChooseX { value: 0 }).is_err(), "{name}");
        assert_eq!(x_range(&r).0, 1, "{name}");

        let result = r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
        check_suspend_delivery(&r, card, 2);
        assert_counter_event(&result.events, card, 2);
        assert_eq!(tapped_lands(&r) as u32, fixed_mana + 2, "{name}");
    }
}

/// CR 107.3d: backing out of the X choice leaves the card in hand with nothing paid.
#[test]
fn x2_canceling_the_x_choice_pays_nothing() {
    let (mut r, card, ..) = detritivore_board(6, |_| ());
    r.act(suspend_action(&r, card)).expect("suspend X begins");
    assert_eq!(x_range(&r), (1, 2));
    let choices: Vec<u32> = legal_actions(r.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseX { value } => Some(value),
            _ => None,
        })
        .collect();
    assert_eq!(choices, [1, 2]);
    r.act(GameAction::CancelCast)
        .expect("the X choice can be canceled");
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);
    assert_eq!(tapped_lands(&r), 0);
    assert_eq!(time_counters(&r, card), 0);
    assert!(legal_actions(r.state()).contains(&suspend_action(&r, card)));
}

/// CR 118.3 + CR 107.3d: mana for {3}{R} alone can't suspend Detritivore, whose X can't
/// be 0. One more Mountain can, for exactly X = 1.
#[test]
fn x3_the_lowest_x_must_be_affordable() {
    for (mountains, payable) in [(4, false), (5, true)] {
        let (mut r, card, ..) = detritivore_board(mountains, |_| ());
        let actions = [suspend_action(&r, card), manual_suspend(&r, card)];
        let offered = legal_actions(r.state());
        assert_eq!(
            actions.iter().any(|action| offered.contains(action)),
            payable,
            "{mountains} Mountains"
        );
        if payable {
            r.act(actions[0].clone()).expect("suspend X begins");
            assert_eq!(x_range(&r), (1, 1));
            r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
            check_suspend_delivery(&r, card, 1);
        } else {
            for action in actions {
                assert!(r.act(action).is_err());
                assert_eq!(r.state().objects[&card].zone, Zone::Hand);
                assert!(matches!(
                    r.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));
            }
        }
    }
}

/// CR 118.3: three lands cover Benalish Commander's lowest suspend cost, {1}{W}{W}, in
/// amount, but it takes two Plains to pay it. Neither payment mode is offered below that.
#[test]
fn x3_the_colored_part_must_be_payable() {
    for (plains, payable) in [(1, false), (2, true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        for i in 0..3 {
            s.add_basic_land(
                P0,
                if i < plains {
                    ManaColor::White
                } else {
                    ManaColor::Green
                },
            );
        }
        let card = creature_card(
            &mut s,
            P0,
            "Benalish Commander",
            (0, 0),
            "{3}{W}",
            BENALISH_COMMANDER,
        );
        let mut r = s.build();
        assert!(restriction_alone(&r, P0, card));
        for action in [suspend_action(&r, card), manual_suspend(&r, card)] {
            let mut copy = GameRunner::from_state(r.state().clone());
            assert_eq!(copy.act(action).is_ok(), payable, "{plains} Plains");
        }
        let offered = legal_actions(r.state());
        assert_eq!(offered.contains(&suspend_action(&r, card)), payable);
        assert!(!offered.contains(&manual_suspend(&r, card)));
        if payable {
            r.act(suspend_action(&r, card)).expect("suspend X begins");
            r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
            check_suspend_delivery(&r, card, 1);
        }
    }
}

/// CR 107.3a + CR 118.3: the floor binds any activated ability with "X can't be 0.".
/// {G} alone would pay Lair of the Hydra's {X}{G} for X = 0 only, so it isn't offered.
#[test]
fn x3_an_activated_ability_is_offered_only_at_its_lowest_x() {
    for (forests, payable) in [(1, false), (2, true)] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        for _ in 0..forests {
            s.add_basic_land(P0, ManaColor::Green);
        }
        let lair = s
            .add_land_from_oracle(P0, "Lair of the Hydra", LAIR_OF_THE_HYDRA)
            .id();
        let mut r = s.build();
        // Its own mana ability would pay for X.
        r.state_mut().objects.get_mut(&lair).unwrap().tapped = true;
        let ability_index = r.state().objects[&lair]
            .abilities
            .iter()
            .position(|ability| ability.min_x_value == 1)
            .expect("the animation ability can't have X = 0");
        let animate = GameAction::ActivateAbility {
            source_id: lair,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        };
        assert_eq!(legal_actions(r.state()).contains(&animate), payable);
        assert_eq!(r.act(animate).is_ok(), payable, "{forests} Forests");
        if payable {
            assert_eq!(x_range(&r), (1, 1));
        }
    }
}

/// CR 116.2f + CR 106.6 + CR 702.126a: suspending isn't casting, so creature-spell mana
/// and improvise neither pay the suspend cost nor raise the X the player may choose.
#[test]
fn x4_spell_only_payments_do_not_fund_suspend_x() {
    for mountains in [4, 5] {
        let (mut r, card, lands, (sage, statuary)) = detritivore_board(mountains, |s| {
            let sage = s
                .add_creature_from_oracle(P0, "Somberwald Sage", 0, 1, SOMBERWALD_SAGE)
                .id();
            let statuary = s
                .add_artifact_from_oracle(P0, "Inspiring Statuary", INSPIRING_STATUARY)
                .id();
            (sage, statuary)
        });
        // Reach guard: the same two permanents do fund casting the card.
        let mut casting = GameRunner::from_state(r.state().clone());
        for land in lands.iter().skip(1) {
            casting.state_mut().objects.get_mut(land).unwrap().tapped = true;
        }
        assert!(can_cast_object_now(casting.state(), P0, card));

        if mountains == 4 {
            assert!(!legal_actions(r.state()).contains(&suspend_action(&r, card)));
            assert!(!legal_actions(r.state()).contains(&manual_suspend(&r, card)));
            continue;
        }
        r.act(suspend_action(&r, card)).expect("suspend X begins");
        assert_eq!(x_range(&r), (1, 1));
        r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
        check_suspend_delivery(&r, card, 1);
        assert!(!r.state().objects[&sage].tapped);
        assert!(!r.state().objects[&statuary].tapped);
    }
}

/// CR 601.2g + CR 107.3d: a manual payment chooses X, then opens the mana window for the
/// locked total.
#[test]
fn x5_manual_suspend_x_chooses_x_before_the_mana_window() {
    let (mut r, card, lands, ()) = detritivore_board(6, |_| ());
    r.act(manual_suspend(&r, card)).expect("suspend X begins");
    assert_eq!(x_range(&r), (1, 2));
    r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(
        r.state().pending_cast.as_ref().expect("payment root").cost,
        parse_mtgjson_mana_cost("{5}{R}")
    );
    for land in lands {
        tap_land(&mut r, land);
    }
    let finished = r
        .act(GameAction::PassPriority)
        .expect("the suspend is paid");
    check_suspend_delivery(&r, card, 2);
    assert_counter_event(&finished.events, card, 2);
    assert_eq!(payment_pool(&r).total(), 0);
}

/// CR 107.3a + CR 601.2f: X is chosen before the total cost is determined, so Zirda's
/// reduction applies to {1}{G} at the lowest X and the Lair's own {G} animates it.
#[test]
fn x3_the_lowest_x_is_priced_after_cost_reductions() {
    for with_zirda in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        if with_zirda {
            s.add_creature(P0, "Zirda, the Dawnwaker", 3, 3)
                .as_legendary()
                .from_oracle_text(ZIRDA_THE_DAWNWAKER);
        }
        let lair = s
            .add_land_from_oracle(P0, "Lair of the Hydra", LAIR_OF_THE_HYDRA)
            .id();
        let mut r = s.build();
        let animate = GameAction::ActivateAbility {
            source_id: lair,
            ability_index: r.state().objects[&lair]
                .abilities
                .iter()
                .position(|ability| ability.min_x_value == 1)
                .expect("the animation ability can't have X = 0"),
            payment_mode: CastPaymentMode::Auto,
        };
        assert_eq!(legal_actions(r.state()).contains(&animate), with_zirda);
        assert_eq!(r.act(animate).is_ok(), with_zirda);
        if with_zirda {
            assert_eq!(x_range(&r).0, 1);
            r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
            r.resolve_top();
            evaluate_layers(r.state_mut());
            let hydra = &r.state().objects[&lair];
            assert!(hydra.tapped, "its own mana paid the cost");
            assert!(hydra.card_types.core_types.contains(&CoreType::Creature));
            assert_eq!(hydra.power(Reader::Outside), Some(1));
        }
    }
}

/// CR 106.6 + CR 107.3d: Detritivore's suspend cost contains {X}, so Rosheen's mana pays
/// any part of it, already floating or not. Nantuko Shaman's {2}{G}{G} contains none.
#[test]
fn x7_mana_for_costs_that_contain_x_pays_suspend_x_only() {
    let rosheen = |s: &mut GameScenario| {
        s.add_creature_from_oracle(P0, "Rosheen Meanderer", 4, 4, ROSHEEN_MEANDERER)
            .id()
    };
    for manual in [false, true] {
        for floating in [false, true] {
            let (mut r, card, lands, giant) = detritivore_board(1, rosheen);
            if floating {
                r.act(mana_ability(&r, giant)).expect("Rosheen adds mana");
                assert_eq!(payment_pool(&r).total(), 4);
            }
            let action = if manual {
                manual_suspend(&r, card)
            } else {
                suspend_action(&r, card)
            };
            assert!(
                legal_actions(r.state()).contains(&suspend_action(&r, card)),
                "manual: {manual}, floating: {floating}"
            );
            r.act(action).expect("suspend X begins");
            assert_eq!(
                x_range(&r),
                (1, 1),
                "manual: {manual}, floating: {floating}"
            );
            r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
            if manual {
                if !floating {
                    r.act(mana_ability(&r, giant)).expect("Rosheen adds mana");
                }
                tap_land(&mut r, lands[0]);
                r.act(GameAction::PassPriority).expect("{1}{3}{R} is paid");
            }
            check_suspend_delivery(&r, card, 1);
            assert!(r.state().objects[&giant].tapped);
            assert_eq!(payment_pool(&r).total(), 0);
        }
    }

    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for _ in 0..2 {
        s.add_basic_land(P0, ManaColor::Green);
    }
    let giant = rosheen(&mut s);
    let card = shaman(&mut s);
    let mut r = s.build();
    for floating in [false, true] {
        if floating {
            r.act(mana_ability(&r, giant)).expect("Rosheen adds mana");
            assert_eq!(payment_pool(&r).total(), 4);
        }
        for action in [suspend_action(&r, card), manual_suspend(&r, card)] {
            assert!(!legal_actions(r.state()).contains(&action));
            let mut copy = GameRunner::from_state(r.state().clone());
            assert!(copy.act(action).is_err(), "floating: {floating}");
        }
    }
}

/// CR 605.3a + CR 107.3d: the payment window offers the Guide in hand, so its mana counts
/// toward the highest X. Only a manual payment exiles it.
#[test]
fn x8_a_mana_ability_in_hand_raises_the_highest_x() {
    let (mut r, card, lands, guide) = detritivore_board(4, |s| {
        s.add_creature_to_hand_from_oracle(P0, "Simian Spirit Guide", 2, 2, SIMIAN_SPIRIT_GUIDE)
            .id()
    });
    assert!(!legal_actions(r.state()).contains(&suspend_action(&r, card)));
    assert!(GameRunner::from_state(r.state().clone())
        .act(suspend_action(&r, card))
        .is_err());

    let action = manual_suspend(&r, card);
    assert!(legal_actions(r.state()).contains(&action));
    r.act(action).expect("suspend X begins");
    assert_eq!(x_range(&r), (1, 1));
    assert_eq!(r.state().objects[&guide].zone, Zone::Hand);
    r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
    for land in lands {
        tap_land(&mut r, land);
    }
    r.act(mana_ability(&r, guide)).expect("the Guide adds {R}");
    assert_eq!(r.state().objects[&guide].zone, Zone::Exile);
    r.act(GameAction::PassPriority).expect("{1}{3}{R} is paid");
    check_suspend_delivery(&r, card, 1);
    assert_eq!(payment_pool(&r).total(), 0);
}

/// CR 106.6 + CR 116.2f: creature-spell mana already floating can't pay a suspend cost, so
/// it neither raises the highest X nor is spent.
#[test]
fn x9_floating_spell_only_mana_does_not_raise_the_highest_x() {
    for mountains in [4, 5] {
        let (mut r, card, _, sage) = detritivore_board(mountains, |s| {
            s.add_creature_from_oracle(P0, "Somberwald Sage", 0, 1, SOMBERWALD_SAGE)
                .id()
        });
        r.act(mana_ability(&r, sage)).expect("the Sage adds mana");
        if matches!(r.state().waiting_for, WaitingFor::ChooseManaColor { .. }) {
            r.act(GameAction::ChooseManaColor {
                choice: ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })
            .expect("the Sage's mana is red");
        }
        assert_eq!(payment_pool(&r).count_color(ManaType::Red), 3);
        let action = suspend_action(&r, card);
        assert_eq!(legal_actions(r.state()).contains(&action), mountains == 5);
        if mountains == 4 {
            assert!(r.act(action).is_err());
            continue;
        }
        r.act(action).expect("suspend X begins");
        assert_eq!(x_range(&r), (1, 1));
        r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
        check_suspend_delivery(&r, card, 1);
        assert_eq!(payment_pool(&r).count_color(ManaType::Red), 3);
        assert_eq!(tapped_lands(&r), 5);
    }
}

/// CR 107.4f + CR 119.4 + CR 107.3d: K'rrik lets 2 life pay each {B} of Roiling Horror's
/// {X}{B}{B}{B}, so those symbols take no mana away from X. The highest X counts only the
/// life the player has, plus what their mana abilities can gain while they pay by hand.
#[test]
fn x13_life_paid_for_colored_mana_raises_the_highest_x() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let horror_board = |permanents: &[&str], life: i32| {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_life(P0, life);
        for name in permanents {
            s.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let card = s.add_real_card(P0, "Roiling Horror", Zone::Hand, db);
        (s.build(), card)
    };
    let krrik = "K'rrik, Son of Yawgmoth";
    for (permanents, life, manual_max, auto_max) in [
        (vec![krrik, "Wastes"], 7, Some(1), Some(1)),
        (vec![krrik, "Wastes"], 5, None, None),
        (vec!["Wastes"], 20, None, None),
        (vec![krrik, "Swamp", "Swamp", "Swamp"], 7, Some(3), Some(3)),
        (vec![krrik, "Swamp", "Swamp", "Swamp"], 5, Some(2), Some(2)),
        // The Talisman's 1 life makes 6, but an automatic payment doesn't use it for life.
        (vec![krrik, "Pristine Talisman"], 5, Some(1), None),
    ] {
        for (manual, highest) in [(true, manual_max), (false, auto_max)] {
            let context = format!("{permanents:?} at {life} life, manual: {manual}");
            let (mut r, card) = horror_board(&permanents, life);
            let action = if manual {
                manual_suspend(&r, card)
            } else {
                suspend_action(&r, card)
            };
            // The manual action is listed when only it can pay.
            let legal = legal_actions(r.state());
            let offered = legal.contains(&action) || legal.contains(&suspend_action(&r, card));
            assert_eq!(offered, highest.is_some(), "{context}");
            let Some(highest) = highest else {
                assert!(r.act(action).is_err(), "{context}");
                assert_eq!(r.state().objects[&card].zone, Zone::Hand, "{context}");
                continue;
            };
            r.act(action).expect("suspend X begins");
            assert_eq!(x_range(&r), (1, highest), "{context}");
        }
    }

    for manual in [true, false] {
        let (mut r, card) = horror_board(&[krrik, "Wastes"], 7);
        r.act(if manual {
            manual_suspend(&r, card)
        } else {
            suspend_action(&r, card)
        })
        .expect("suspend X begins");
        r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
        if manual {
            let wastes = r.state().battlefield.iter().copied().find(|id| {
                r.state().objects[id]
                    .card_types
                    .core_types
                    .contains(&CoreType::Land)
            });
            tap_land(&mut r, wastes.expect("the Wastes"));
            r.act(GameAction::PassPriority).expect("pay the cost");
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::PhyrexianPayment { player: P0, ref shards, .. } if shards.len() == 3
        ));
        let result = r
            .act(GameAction::SubmitPhyrexianChoices {
                choices: vec![engine::types::game_state::ShardChoice::PayLife; 3],
            })
            .expect("one mana and 6 life suspend the Horror");
        check_suspend_delivery(&r, card, 1);
        assert_counter_event(&result.events, card, 1);
        assert_eq!(r.state().players[0].life, 1);
        assert_eq!(tapped_lands(&r), 1);
        assert_eq!(payment_pool(&r).total(), 0);
    }
}

/// CR 119.4 + CR 601.2g + CR 107.3d: the highest X of a manual payment counts only life the
/// player can have when they pay: what they have, plus what their mana abilities can gain
/// now. Roiling Horror costs {X}{B}{B}{B}, and K'rrik lets 2 life pay each {B}.
#[test]
fn x19_only_life_that_can_be_gained_now_raises_the_highest_x() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let talisman = "Pristine Talisman";
    let horror_board = |life: i32, others: &[&str], tapped: &[&str], banana: bool| {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_life(P0, life);
        for name in ["K'rrik, Son of Yawgmoth", "Swamp", "Swamp", "Swamp"]
            .iter()
            .chain(others)
        {
            s.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let tapped: Vec<_> = tapped
            .iter()
            .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db))
            .collect();
        if banana {
            // The token Kibo, Uktabi Prince creates.
            s.add_artifact_from_oracle(
                P0,
                "Banana",
                "{T}, Sacrifice this token: Add {R} or {G}. You gain 2 life.",
            );
        }
        let card = s.add_real_card(P0, "Roiling Horror", Zone::Hand, db);
        let mut r = s.build();
        for id in tapped {
            r.state_mut().objects.get_mut(&id).unwrap().tapped = true;
        }
        (r, card)
    };
    for (life, others, tapped, banana, highest) in [
        // Two {B} are paid with life, so a Swamp pays the third.
        (5, vec![], vec![], false, 2),
        (5, vec![], vec![talisman], false, 2),
        // Untapped, the Talisman adds {C} and makes it 6 life: three {B}.
        (5, vec![talisman], vec![], false, 4),
        (5, vec![talisman], vec![talisman], false, 4),
        // 3 life and one Talisman pay two {B}, not three.
        (3, vec![talisman], vec![], false, 3),
        // The amount gained is what the board makes it.
        (5, vec![talisman, "Leyline of Punishment"], vec![], false, 3),
        (4, vec![talisman], vec![], false, 3),
        (4, vec![talisman, "Boon Reflection"], vec![], false, 4),
        // A color choice and a sacrifice don't hide the 2 life.
        (4, vec![], vec![], true, 4),
    ] {
        let context = format!("{others:?}, tapped {tapped:?}, Banana {banana}, {life} life");
        let (mut r, card) = horror_board(life, &others, &tapped, banana);
        r.act(manual_suspend(&r, card)).expect("suspend X begins");
        assert_eq!(x_range(&r), (1, highest), "{context}");
        assert!(
            r.act(GameAction::ChooseX { value: highest + 1 }).is_err(),
            "{context}"
        );
    }

    // The highest X is then paid: with the Talisman already tapped, and with two untapped.
    for (others, tapped, x, by_life) in [
        (vec![], vec![talisman], 2, 2),
        (vec![talisman, talisman], vec![], 5, 3),
    ] {
        let (mut r, card) = horror_board(5, &others, &tapped, false);
        r.act(manual_suspend(&r, card)).expect("suspend X begins");
        assert_eq!(x_range(&r), (1, x));
        r.act(GameAction::ChooseX { value: x }).expect("choose X");
        let sources: Vec<_> = r
            .state()
            .battlefield
            .iter()
            .copied()
            .filter(|id| {
                let object = &r.state().objects[id];
                !object.tapped && ["Swamp", talisman].contains(&object.name.as_str())
            })
            .collect();
        for source in sources {
            tap_land(&mut r, source);
        }
        r.act(GameAction::PassPriority).expect("pay the cost");
        let mut choices = vec![engine::types::game_state::ShardChoice::PayLife; by_life];
        choices.resize(3, engine::types::game_state::ShardChoice::PayMana);
        r.act(GameAction::SubmitPhyrexianChoices { choices })
            .expect("the mana and life pay the highest X");
        check_suspend_delivery(&r, card, x);
        assert_eq!(r.state().players[0].life, 1);
        assert_eq!(payment_pool(&r).total(), 0);
    }
}

/// CR 118.3 + CR 107.3d: every X the payment can pay may be chosen, including with mana
/// other objects add when a land is tapped. {X}{3}{R} at X = 1 needs five mana.
#[test]
fn x14_mana_added_by_other_objects_raises_the_highest_x() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    for (name, mountains, highest) in [
        ("Mana Flare", 2, None),
        ("Mana Flare", 3, Some(2)),
        ("Mana Reflection", 3, Some(2)),
        ("Nyxbloom Ancient", 1, None),
        ("Nyxbloom Ancient", 2, Some(2)),
    ] {
        for manual in [true, false] {
            let context = format!("{name}, {mountains} Mountains, manual: {manual}");
            let (mut r, card, lands, _) = detritivore_board(mountains, |s| {
                s.add_real_card(P0, name, Zone::Battlefield, db);
            });
            let action = if manual {
                manual_suspend(&r, card)
            } else {
                suspend_action(&r, card)
            };
            // The manual action is listed when only it can pay.
            let legal = legal_actions(r.state());
            let offered = legal.contains(&action) || legal.contains(&suspend_action(&r, card));
            assert_eq!(offered, highest.is_some(), "{context}");
            let Some(highest) = highest else {
                assert!(r.act(action).is_err(), "{context}");
                continue;
            };
            r.act(action).expect("suspend X begins");
            assert_eq!(x_range(&r), (1, highest), "{context}");
            r.act(GameAction::ChooseX { value: highest })
                .expect("the highest X can be paid");
            if manual {
                for land in lands {
                    tap_land(&mut r, land);
                }
                r.act(GameAction::PassPriority).expect("pay the cost");
            }
            check_suspend_delivery(&r, card, highest);
            assert_eq!(payment_pool(&r).total(), 0, "{context}");
        }
    }
}

/// CR 118.3 + CR 601.2b: the same holds for the other announcements whose X can't be 0. With
/// Nyxbloom Ancient, two Mountains pay {X}{3}{R} at X = 2 for a Detritivore The Face of Boe
/// has cast, and Lair of the Hydra alone pays its own {X}{G} at X = 2.
#[test]
fn x18_mana_added_by_other_objects_counts_wherever_x_cannot_be_0() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let (mut r, card, _, face) = detritivore_board(2, |s| {
        s.add_real_card(P0, "Nyxbloom Ancient", Zone::Battlefield, db);
        face_of_boe(s)
    });
    assert!(cards_offered_by(&mut r, face).contains(&card));
    r.act(choose_card(card)).expect("Detritivore is cast");
    assert_eq!(x_range(&r), (1, 2));
    r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
    assert_eq!(r.state().objects[&card].zone, Zone::Stack);
    assert_eq!(tapped_lands(&r), 2);

    let (mut r, _, _, lair) = detritivore_board(0, |s| {
        s.add_real_card(P0, "Nyxbloom Ancient", Zone::Battlefield, db);
        s.add_land_from_oracle(P0, "Lair of the Hydra", LAIR_OF_THE_HYDRA)
            .id()
    });
    let animate = legal_actions(r.state())
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::ActivateAbility { source_id, ability_index: 1, .. }
                if *source_id == lair)
        })
        .expect("the Lair's ability is offered");
    r.act(animate).expect("the Lair's ability is announced");
    assert_eq!(x_range(&r), (1, 2));
    r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(tapped_lands(&r), 1);
}

/// Activates the ability of `source` that lets the player cast a spell from hand (The Face
/// of Boe), accepts its offer if there is one, and returns the cards offered.
fn cards_offered_by(r: &mut GameRunner, source: ObjectId) -> Vec<ObjectId> {
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("the ability is activated");
    r.resolve_top();
    assert!(r.state().objects[&source].tapped);
    cards_offered(r)
}

/// Accepts the offer to cast a spell from hand, if there is one, and returns the cards.
fn cards_offered(r: &mut GameRunner) -> Vec<ObjectId> {
    if matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        r.act(GameAction::DecideOptionalEffect { accept: true })
            .expect("the player may cast a spell");
    }
    match &r.state().waiting_for {
        WaitingFor::EffectZoneChoice { cards, .. } => cards.clone(),
        WaitingFor::Priority { player: P0 } => {
            assert!(r.state().stack.is_empty());
            vec![]
        }
        other => panic!("expected the card choice or priority, got {other:?}"),
    }
}

fn face_of_boe(s: &mut GameScenario) -> ObjectId {
    // A nonbasic land in an opponent's graveyard, so Detritivore isn't 0/0.
    s.add_land_to_graveyard(P1, "Command Tower");
    s.add_creature_from_oracle(P0, "The Face of Boe", 3, 5, THE_FACE_OF_BOE)
        .id()
}

/// CR 608.2d + CR 118.9 + CR 702.62a: The Face of Boe has Detritivore cast for its printed
/// suspend cost, whose X can't be 0. {3}{R} isn't enough, so the card isn't offered, and
/// {1}{3}{R} is.
#[test]
fn x10_a_spell_cast_for_its_suspend_x_cost_keeps_the_floor() {
    for (mountains, payable) in [(4, false), (5, true)] {
        let (mut r, card, _, face) = detritivore_board(mountains, face_of_boe);
        let offered = cards_offered_by(&mut r, face);
        assert_eq!(offered.contains(&card), payable, "{mountains} Mountains");
        if !payable {
            assert!(r.act(choose_card(card)).is_err());
            assert_eq!(r.state().objects[&card].zone, Zone::Hand);
            continue;
        }
        assert!(legal_actions(r.state()).contains(&choose_card(card)));
        r.act(choose_card(card)).expect("Detritivore is cast");
        assert_eq!(x_range(&r), (1, 1));
        assert!(r.act(GameAction::ChooseX { value: 0 }).is_err());
        r.act(GameAction::ChooseX { value: 1 }).expect("X is 1");
        assert_eq!(r.state().objects[&card].zone, Zone::Stack);
        assert_eq!(tapped_lands(&r), 5);
        r.resolve_top();
        assert_eq!(r.state().objects[&card].zone, Zone::Battlefield);
        assert_eq!(time_counters(&r, card), 0);
    }
}

/// CR 608.2d + CR 118.3: only the cards whose suspend cost can be paid are offered, whether
/// or not it has {X}. Nantuko Shaman's is {2}{G}{G}, Lotus Bloom's {0}.
#[test]
fn x11_the_face_of_boe_offers_only_suspend_costs_that_can_be_paid() {
    for (forests, payable) in [(3, false), (4, true)] {
        let (mut r, detritivore, _, (face, shaman, bloom)) = detritivore_board(0, |s| {
            for _ in 0..forests {
                s.add_basic_land(P0, ManaColor::Green);
            }
            let bloom = s
                .add_artifact_to_hand_from_oracle(P0, "Lotus Bloom", LOTUS_BLOOM)
                .with_mana_cost(ManaCost::NoCost)
                .id();
            (face_of_boe(s), shaman(s), bloom)
        });
        let offered = cards_offered_by(&mut r, face);
        assert!(offered.contains(&bloom), "{forests} Forests");
        assert!(!offered.contains(&detritivore), "{forests} Forests");
        assert_eq!(offered.contains(&shaman), payable, "{forests} Forests");
        let cast = if payable { shaman } else { bloom };
        r.act(choose_card(cast)).expect("the offered card is cast");
        assert_eq!(r.state().objects[&cast].zone, Zone::Stack);
        assert_eq!(tapped_lands(&r), if payable { 4 } else { 0 });
    }
}

/// CR 601.2f + CR 118.9d: increases and reductions apply to an alternative cost, so whether
/// Lotus Bloom's {0} can be paid is decided from the total: {1} under Sphere of Resistance,
/// and {0} again with Foundry Inspector.
#[test]
fn x15_the_face_of_boe_judges_the_total_cost() {
    for (spheres, inspector, forests, payable) in [
        (1, false, 0, false),
        (1, false, 1, true),
        (2, false, 1, false),
        (1, true, 0, true),
        (0, false, 0, true),
    ] {
        let context = format!("{spheres} Spheres, Inspector: {inspector}, {forests} Forests");
        let (mut r, _, _, (face, bloom)) = detritivore_board(0, |s| {
            for _ in 0..forests {
                s.add_basic_land(P0, ManaColor::Green);
            }
            for _ in 0..spheres {
                s.add_artifact_from_oracle(P1, "Sphere of Resistance", SPHERE_OF_RESISTANCE);
            }
            if inspector {
                s.add_creature_from_oracle(P0, "Foundry Inspector", 3, 2, FOUNDRY_INSPECTOR);
            }
            let bloom = s
                .add_artifact_to_hand_from_oracle(P0, "Lotus Bloom", LOTUS_BLOOM)
                .with_mana_cost(ManaCost::NoCost)
                .id();
            (face_of_boe(s), bloom)
        });
        let offered = cards_offered_by(&mut r, face);
        assert_eq!(offered.contains(&bloom), payable, "{context}");
        if payable {
            r.act(choose_card(bloom)).expect("Lotus Bloom is cast");
            assert_eq!(r.state().objects[&bloom].zone, Zone::Stack, "{context}");
            assert_eq!(tapped_lands(&r), forests, "{context}");
        } else {
            assert_eq!(r.state().objects[&bloom].zone, Zone::Hand, "{context}");
        }
    }
}

/// Starts `P0`'s next turn and passes until `card` leaves exile, a target is asked for, or
/// the draw step. Whether a cast was offered; every offer is accepted.
fn upkeep_offers_cast(r: &mut GameRunner, card: ObjectId) -> bool {
    {
        let state = r.state_mut();
        for (_, object) in state.objects.iter_mut() {
            object.tapped &= object.controller != P0;
        }
        state.turn_number += 2;
        state.phase = Phase::Untap;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    let mut offered = false;
    for _ in 0..40 {
        if r.state().phase == Phase::Draw || r.state().objects[&card].zone != Zone::Exile {
            break;
        }
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                offered = true;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::TargetSelection { player: P0, .. } => break,
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("the upkeep advances");
    }
    offered
}

/// Leaves one time counter on the suspended `card`.
fn leave_one_time_counter(r: &mut GameRunner, card: ObjectId) {
    r.state_mut()
        .objects
        .get_mut(&card)
        .expect("the suspended card")
        .counters_mut(Reader::Outside)
        .insert(CounterType::Time, 1);
}

fn destroy(r: &mut GameRunner, permanents: &[ObjectId]) {
    for &id in permanents {
        engine::game::zones::move_to_zone(r.state_mut(), id, Zone::Graveyard, &mut Vec::new());
    }
}

/// CR 118.9d + CR 608.2d + CR 702.62a: the same total decides the cast suspend's last time
/// counter allows "without paying its mana cost". Under Sphere of Resistance it costs {1}.
/// Without that mana the cast isn't offered and the card stays in exile, with a target
/// (Ancestral Vision) or without one (Lotus Bloom).
#[test]
fn x16_a_suspended_card_is_offered_only_when_its_tax_can_be_paid() {
    for (name, mana_to_suspend, has_target) in
        [("Lotus Bloom", 0, false), ("Ancestral Vision", 1, true)]
    {
        for lands_left in [0, 1] {
            let context = format!("{name} with {lands_left} lands");
            let (mut r, _, _, (card, islands)) = detritivore_board(0, |s| {
                let islands: Vec<_> = (0..2)
                    .map(|_| s.add_basic_land(P0, ManaColor::Blue))
                    .collect();
                s.add_artifact_from_oracle(P1, "Sphere of Resistance", SPHERE_OF_RESISTANCE);
                let card = if has_target {
                    s.add_spell_to_hand_from_oracle(P0, name, false, ANCESTRAL_VISION)
                } else {
                    s.add_artifact_to_hand_from_oracle(P0, name, LOTUS_BLOOM)
                }
                .with_mana_cost(ManaCost::NoCost)
                .id();
                (card, islands)
            });
            r.act(suspend_action(&r, card)).expect("suspend the card");
            assert_eq!(tapped_lands(&r), mana_to_suspend, "{context}");
            leave_one_time_counter(&mut r, card);
            destroy(&mut r, &islands[lands_left..]);

            let payable = lands_left == 1;
            assert_eq!(upkeep_offers_cast(&mut r, card), payable, "{context}");
            assert_eq!(time_counters(&r, card), 0, "{context}");
            if payable && has_target {
                r.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P0)),
                })
                .expect("target a player");
            }
            let object = &r.state().objects[&card];
            assert_eq!(
                object.zone,
                if payable { Zone::Stack } else { Zone::Exile },
                "{context}"
            );
            assert!(object.casting_permissions.is_empty() || payable);
            let tapped = r.state().battlefield.iter();
            let tapped = tapped.filter(|id| r.state().objects[id].tapped).count();
            assert_eq!(tapped, lands_left, "{context}");
        }
    }
}

/// CR 118.9d + CR 608.2d: the other single-card free casts are judged the same way, also
/// when the spell needs a target. Under Sphere of Resistance: rebound (Distortion Strike), a
/// card in your own graveyard (Torrential Gearhulk) and one in an opponent's (Memory
/// Plunder), each with and without the last {1}.
#[test]
fn x20_other_free_casts_are_offered_only_when_their_tax_can_be_paid() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let cast = |r: &mut GameRunner, spell: ObjectId| {
        let card_id = r.state().objects[&spell].card_id;
        r.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
    };
    let target = |r: &mut GameRunner, target: TargetRef| {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            r.act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .expect("choose the target");
        }
    };

    for payable in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            s.with_library_top(player, &["Wastes"; 8]);
        }
        let islands = [0; 2].map(|_| s.add_basic_land(P0, ManaColor::Blue));
        s.add_artifact_from_oracle(P1, "Sphere of Resistance", SPHERE_OF_RESISTANCE);
        let bears = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        s.add_creature(P0, "Runeclaw Bear", 2, 2);
        let strike = s.add_real_card(P0, "Distortion Strike", Zone::Hand, db);
        let mut r = s.build();
        cast(&mut r, strike);
        target(&mut r, TargetRef::Object(bears));
        r.resolve_top();
        assert_eq!(r.state().objects[&strike].zone, Zone::Exile);
        destroy(&mut r, &islands[usize::from(payable)..]);
        assert_eq!(upkeep_offers_cast(&mut r, strike), payable, "rebound");
        if payable {
            target(&mut r, TargetRef::Object(bears));
        }
        assert_eq!(
            r.state().objects[&strike].zone,
            if payable { Zone::Stack } else { Zone::Exile }
        );
    }

    for (name, mana, graveyard) in [("Torrential Gearhulk", 7, P0), ("Memory Plunder", 5, P1)] {
        for payable in [false, true] {
            let context = format!("{name}, payable: {payable}");
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            for _ in 0..mana + usize::from(payable) {
                s.add_basic_land(P0, ManaColor::Blue);
            }
            s.add_artifact_from_oracle(P1, "Sphere of Resistance", SPHERE_OF_RESISTANCE);
            let bolt = s.add_real_card(graveyard, "Lightning Bolt", Zone::Graveyard, db);
            let spell = s.add_real_card(P0, name, Zone::Hand, db);
            let mut r = s.build();
            cast(&mut r, spell);
            let mut offered = false;
            for _ in 0..20 {
                let action = match &r.state().waiting_for {
                    WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
                    _ if r.state().objects[&bolt].zone == Zone::Stack => break,
                    WaitingFor::Priority { .. } => GameAction::PassPriority,
                    WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                        offered = true;
                        GameAction::DecideOptionalEffect { accept: true }
                    }
                    _ => GameAction::ChooseTarget {
                        target: Some(if offered {
                            TargetRef::Player(P1)
                        } else {
                            TargetRef::Object(bolt)
                        }),
                    },
                };
                r.act(action).expect("the resolution advances");
            }
            assert_eq!(offered, payable, "{context}");
            let zone = r.state().objects[&bolt].zone;
            assert_eq!(
                zone,
                if payable {
                    Zone::Stack
                } else {
                    Zone::Graveyard
                },
                "{context}"
            );
            assert_eq!(tapped_lands(&r), mana + usize::from(payable), "{context}");
        }
    }
}

/// CR 118.9d + CR 608.2d: a spell picked from hand to cast for free is offered by the same
/// total. Omnispell Adept's activation costs {2}{U}, and Sphere of Resistance makes the free
/// Divination cost {1} more.
#[test]
fn x17_a_free_cast_from_hand_is_offered_only_when_its_tax_can_be_paid() {
    for (islands, payable) in [(3, false), (4, true)] {
        let (mut r, _, _, (adept, divination)) = detritivore_board(0, |s| {
            for _ in 0..islands {
                s.add_basic_land(P0, ManaColor::Blue);
            }
            s.add_artifact_from_oracle(P1, "Sphere of Resistance", SPHERE_OF_RESISTANCE);
            let adept = s
                .add_creature_from_oracle(P0, "Omnispell Adept", 3, 4, OMNISPELL_ADEPT)
                .id();
            let divination = s
                .add_spell_to_hand_from_oracle(P0, "Divination", false, "Draw two cards.")
                .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
                .id();
            (adept, divination)
        });
        let offered = cards_offered_by(&mut r, adept);
        assert_eq!(offered.contains(&divination), payable, "{islands} Islands");
        if payable {
            r.act(choose_card(divination)).expect("Divination is cast");
            assert_eq!(r.state().objects[&divination].zone, Zone::Stack);
            assert_eq!(tapped_lands(&r), 4);
        }
    }

    // Sram's Expertise costs {3}{W}{W} under Sphere, and its Lightning Bolt costs {1}.
    for (plains, payable) in [(5, false), (6, true)] {
        let (mut r, _, _, (expertise, bolt)) = detritivore_board(0, |s| {
            for _ in 0..plains {
                s.add_basic_land(P0, ManaColor::White);
            }
            s.add_artifact_from_oracle(P1, "Sphere of Resistance", SPHERE_OF_RESISTANCE);
            [
                ("Sram's Expertise", false, "{2}{W}{W}", SRAMS_EXPERTISE),
                (
                    "Lightning Bolt",
                    true,
                    "{R}",
                    "Lightning Bolt deals 3 damage to any target.",
                ),
            ]
            .map(|(name, instant, cost, text)| {
                s.add_spell_to_hand_from_oracle(P0, name, instant, text)
                    .with_mana_cost(parse_mtgjson_mana_cost(cost))
                    .id()
            })
            .into()
        });
        let card_id = r.state().objects[&expertise].card_id;
        r.act(GameAction::CastSpell {
            object_id: expertise,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Sram's Expertise");
        r.resolve_top();
        let offered = cards_offered(&mut r);
        assert_eq!(offered.contains(&bolt), payable, "{plains} Plains");
        if payable {
            r.act(choose_card(bolt)).expect("Lightning Bolt is cast");
            r.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target the opponent");
            assert_eq!(r.state().objects[&bolt].zone, Zone::Stack);
            assert_eq!(tapped_lands(&r), 6);
        }
    }
}

/// CR 601.2f + CR 106.6: the total cost of a spell cast for its suspend cost contains the
/// {X} of that cost, so Rosheen's mana pays any part of it, already floating or not.
/// Nantuko Shaman's suspend cost {2}{G}{G} contains none, so the Face doesn't offer it.
#[test]
fn x12_mana_for_costs_that_contain_x_pays_a_borrowed_suspend_x_cost() {
    for (forests, highest_x) in [(0, 1), (2, 3)] {
        for floating in [false, true] {
            let (mut r, card, _, (face, giant)) = detritivore_board(1, |s| {
                for _ in 0..forests {
                    s.add_basic_land(P0, ManaColor::Green);
                }
                let giant = s
                    .add_creature_from_oracle(P0, "Rosheen Meanderer", 4, 4, ROSHEEN_MEANDERER)
                    .id();
                shaman(s);
                (face_of_boe(s), giant)
            });
            if floating {
                r.act(mana_ability(&r, giant)).expect("Rosheen adds mana");
                assert_eq!(payment_pool(&r).total(), 4);
            }
            // Reach guard: the printed {2}{R}{R} can't use Rosheen's mana.
            assert!(!can_cast_object_now(r.state(), P0, card));
            let context = format!("Forests: {forests}, floating: {floating}");
            assert_eq!(cards_offered_by(&mut r, face), vec![card], "{context}");
            r.act(choose_card(card)).expect("Detritivore is cast");
            assert_eq!(x_range(&r), (1, highest_x), "{context}");
            r.act(GameAction::ChooseX { value: highest_x })
                .expect("the highest X can be paid");
            assert_eq!(r.state().objects[&card].zone, Zone::Stack, "{context}");
            assert!(r.state().objects[&giant].tapped);
            assert_eq!(tapped_lands(&r), 1 + forests);
            assert_eq!(payment_pool(&r).total(), 0);
        }
    }
}

/// CR 702.62a, clause by clause for Detritivore: each upkeep removal from the exiled card
/// destroys a nonbasic land, and removing the last counter casts it for free with haste.
#[test]
fn x6_detritivore_destroys_a_land_per_counter_then_is_cast() {
    let (mut r, card, _, [first, second]) = detritivore_board(6, |s| {
        // Two nonbasic lands to destroy, and one already in the graveyard so the
        // creature is not 0/0 whichever land goes last.
        s.add_land_to_graveyard(P1, "Command Tower");
        ["Wasteland", "Strip Mine"]
            .map(|name| s.add_land_from_oracle(P1, name, "{T}: Add {C}.").id())
    });
    r.act(suspend_action(&r, card)).expect("suspend X begins");
    r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
    check_suspend_delivery(&r, card, 2);

    for (land, left) in [(first, 1), (second, 0)] {
        {
            let state = r.state_mut();
            state.turn_number += 2;
            state.phase = Phase::Untap;
            state.active_player = P0;
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        for _ in 0..40 {
            let done = r.state().objects[&land].zone == Zone::Graveyard
                && r.state().stack.is_empty()
                && (left > 0 || r.state().objects[&card].zone == Zone::Battlefield);
            if done {
                break;
            }
            let action = match &r.state().waiting_for {
                WaitingFor::Priority { .. } => GameAction::PassPriority,
                WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::TriggerTargetSelection { player: P0, .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(land)),
                },
                WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                other => panic!("unexpected prompt {other:?}"),
            };
            r.act(action).expect("the upkeep advances");
        }
        assert_eq!(r.state().objects[&land].zone, Zone::Graveyard);
        assert_eq!(time_counters(&r, card), left);
    }
    evaluate_layers(r.state_mut());
    let creature = &r.state().objects[&card];
    assert_eq!(creature.zone, Zone::Battlefield);
    assert!(creature.has_keyword(&Keyword::Haste));
    assert_eq!(creature.power(Reader::Outside), Some(3));
}

#[test]
fn suspend_cards_without_a_cast_route_from_hand_are_offered() {
    let (r, (bloom, cicadas)) = board(|s| {
        let bloom = s
            .add_artifact_to_hand_from_oracle(P0, "Lotus Bloom", LOTUS_BLOOM)
            .with_mana_cost(ManaCost::NoCost)
            .id();
        (
            bloom,
            spell(
                s,
                P0,
                "17-Year Cicadas",
                false,
                "{7}{W}",
                SEVENTEEN_YEAR_CICADAS,
            ),
        )
    });
    assert_suspend(&r, bloom, true);
    assert_suspend(&r, cicadas, true);
}

fn think_twice(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_graveyard(P0, "Think Twice", true)
        .from_oracle_text_with_keywords(&["Flashback"], THINK_TWICE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .id()
}

/// Whether P0 can cast `card`, with the submitted cast agreeing.
fn cast_accepted(r: &GameRunner, card: ObjectId) -> bool {
    let mut copy = GameRunner::from_state(r.state().clone());
    let accepted = copy
        .act(GameAction::CastSpell {
            object_id: card,
            card_id: r.state().objects[&card].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .is_ok();
    let zone = if accepted {
        Zone::Stack
    } else {
        Zone::Graveyard
    };
    assert_eq!(copy.state().objects[&card].zone, zone);
    assert_eq!(can_cast_object_now(r.state(), P0, card), accepted);
    accepted
}

/// CR 601.3 + CR 101.2: the cast proposal still reads the zone check.
#[test]
fn z1_zone_check_still_stops_the_cast() {
    for cage in [false, true] {
        let (r, card) = board(|s| {
            if cage {
                s.add_artifact_from_oracle(P1, "Grafdigger's Cage", GRAFDIGGERS_CAGE);
            }
            think_twice(s)
        });
        assert_eq!(cast_accepted(&r, card), !cage);
        let offered = legal_actions(r.state())
            .iter()
            .any(|a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == card));
        assert_eq!(offered, !cage);
    }
}

/// CR 601.3: the cast proposal still reads the hand-only lock.
#[test]
fn z2_hand_only_lock_still_stops_the_cast() {
    let (mut r, (wrath, card)) = board(|s| {
        let wrath = spell(s, P1, "Avatar's Wrath", false, "{2}{W}{W}", AVATARS_WRATH);
        (wrath, think_twice(s))
    });
    window(&mut r, P1, Phase::PreCombatMain);
    assert!(cast_accepted(&r, card));
    give_priority(&mut r, P1);
    r.cast(wrath).resolve().assert_zone(&[wrath], Zone::Exile);
    window(&mut r, P1, Phase::PreCombatMain);
    assert!(!cast_accepted(&r, card));
}

/// CR 116.2f: naming Greater Gargadon with Pithing Needle cannot stop its suspend special action.
#[test]
fn n1_pithing_needle_allows_the_suspend_special_action() {
    let (mut r, (needle, gargadon)) = board(|s| {
        let needle = s
            .add_artifact_from_oracle(P1, "Pithing Needle", PITHING_NEEDLE)
            .id();
        let gargadon = s
            .add_creature_to_hand_from_oracle(P0, "Greater Gargadon", 9, 7, GREATER_GARGADON)
            .with_mana_cost(parse_mtgjson_mana_cost("{9}{R}"))
            .id();
        (needle, gargadon)
    });
    name_card(&mut r, needle, "Rift Bolt");
    assert_suspend(&r, gargadon, true);
    name_card(&mut r, needle, "Greater Gargadon");
    assert_suspend(&r, gargadon, true);

    let mut exiled = suspended(&r, gargadon).expect("hand action takes place under Needle");
    let index = exiled.state().objects[&gargadon]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                *ability.effect,
                engine::types::ability::Effect::RemoveCounter { .. }
            )
        })
        .expect("printed exile activation");
    let sacrifice = GameAction::ActivateAbility {
        source_id: gargadon,
        ability_index: index,
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(!legal_actions(exiled.state()).contains(&sacrifice));
    assert!(exiled.act(sacrifice.clone()).is_err());
    name_card(&mut exiled, needle, "Rift Bolt");
    assert!(legal_actions(exiled.state()).contains(&sacrifice));
    assert!(matches!(
        exiled.act(sacrifice).unwrap().waiting_for,
        WaitingFor::PayCost { .. }
    ));
}

/// CR 702.62a: Suspended Sentence costs {1}{B} to suspend even with Zirda.
#[test]
fn n2_suspend_does_not_get_activated_ability_discounts() {
    for extra_land in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let swamp = s.add_basic_land(P0, ManaColor::Black);
        if extra_land {
            s.add_basic_land(P0, ManaColor::Green);
        }
        s.add_creature(P0, "Zirda, the Dawnwaker", 3, 3)
            .as_legendary()
            .from_oracle_text("Companion — Each permanent card in your starting deck has an activated ability.\nAbilities you activate that aren't mana abilities cost {2} less to activate. This effect can't reduce the mana in that cost to less than one mana.\n{1}, {T}: Target creature can't block this turn.");
        let millstone = s
            .add_artifact_from_oracle(P0, "Millstone", "{2}, {T}: Target player mills two cards.")
            .id();
        let milled = [
            s.add_land_to_library_top(P1, "Forest").id(),
            s.add_land_to_library_top(P1, "Island").id(),
        ];
        let card = sentence(&mut s);
        let mut r = s.build();
        window(&mut r, P0, Phase::PreCombatMain);
        assert_eq!(
            readings(&r, card),
            [extra_land, extra_land, true],
            "offer and enforcement require the full suspend cost"
        );
        if !extra_land {
            let mut paid_activation = GameRunner::from_state(r.state().clone());
            paid_activation
                .activate(millstone, 0)
                .target_player(P1)
                .resolve();
            assert!(paid_activation.state().objects[&swamp].tapped);
            assert!(paid_activation.state().objects[&millstone].tapped);
            assert_eq!(payment_pool(&paid_activation).total(), 0);
            assert!(milled
                .iter()
                .all(|id| { paid_activation.state().objects[id].zone == Zone::Graveyard }));
        }
    }
}

fn manual_suspend(r: &GameRunner, card: ObjectId) -> GameAction {
    GameAction::ActivateAbility {
        source_id: card,
        ability_index: suspend_index(r, card).expect("indexed Suspend action"),
        payment_mode: CastPaymentMode::Manual,
    }
}

fn choose_card(card: ObjectId) -> GameAction {
    GameAction::SelectCards { cards: vec![card] }
}

fn mana_ability(r: &GameRunner, object: ObjectId) -> GameAction {
    let (_, _, mut grouped) = engine::ai_support::legal_actions_for_viewer(r.state(), P0);
    let actions = grouped.remove(&object).unwrap_or_default();
    actions
        .into_iter()
        .find(|action| match action {
            GameAction::ActivateAbility { source_id, .. } => *source_id == object,
            GameAction::TapLandForMana { selection, .. }
            | GameAction::ActivateManaSource { selection } => selection.source.object_id == object,
            _ => false,
        })
        .unwrap_or_else(|| {
            panic!(
                "expected a mana action for {object:?} during {:?}",
                r.state().waiting_for
            )
        })
}

fn tap_land(r: &mut GameRunner, land: ObjectId) {
    let action = mana_ability(r, land);
    r.act(action).expect("the land adds mana");
}

fn payment_pool(r: &GameRunner) -> &engine::types::mana::ManaPool {
    &r.state().players[P0.0 as usize].mana_pool
}

fn check_suspend_delivery(r: &GameRunner, card: ObjectId, count: u32) {
    let object = &r.state().objects[&card];
    assert_eq!(object.zone, Zone::Exile);
    assert!(!object.face_down);
    assert_eq!(object.counters(Reader::Outside)[&CounterType::Time], count);
    assert!(r.state().stack.is_empty());
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn assert_counter_event(events: &[GameEvent], card: ObjectId, count: u32) {
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::CounterAdded {
            object_id, counter_type: CounterType::Time, count: added, actor: P0,
            instruction_lead: _,
            zone: _,
            battlefield_incarnation: _,
        } if *object_id == card && *added == count))
            .count(),
        1
    );
    assert!(!events.iter().any(
        |event| matches!(event, GameEvent::AbilityActivated { source_id, .. } if *source_id == card)
    ));
}

fn open_manual_suspend(r: &mut GameRunner, card: ObjectId, mana: &str) {
    let action = manual_suspend(r, card);
    assert!(
        legal_actions(r.state()).contains(&action),
        "Manual Suspend is offered"
    );
    let opened = r.act(action).expect("the offered action opens payment");
    assert!(matches!(
        opened.waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(
        r.state().pending_cast.as_ref().expect("payment root").cost,
        parse_mtgjson_mana_cost(mana),
    );
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);
    assert!(opened.events.iter().all(
        |event| !matches!(event, GameEvent::CounterAdded { object_id, .. } if *object_id == card)
    ));
}

fn familiar(s: &mut GameScenario) -> ObjectId {
    s.add_creature(P0, "Skirge Familiar", 3, 2)
        .from_oracle_text_with_keywords(&["Flying"], "Flying\nDiscard a card: Add {B}.")
        .id()
}

fn discard_choices(r: &GameRunner) -> &[ObjectId] {
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Discard,
        choices,
        count: 1,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected the Familiar's discard cost, got {:?}",
            r.state().waiting_for
        );
    };
    choices
}

/// CR 118.3 + CR 702.62a: the hand action holds one exact occurrence for self-exile.
/// CR 701.9b + CR 400.2: with two spare copies the Familiar's discard is still a
/// choice among the spares; a lone discardable card is paid without a prompt.
#[test]
fn suspend_payment_holds_the_announced_hand_occurrence() {
    for spare in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let swamp = s.add_basic_land(P0, ManaColor::Black);
        let skirge = familiar(&mut s);
        let card = sentence(&mut s);
        let extra = spare.then(|| [sentence(&mut s), sentence(&mut s)]);
        let mut r = s.build();
        assert!(restriction_alone(&r, P0, card));
        assert!(!legal_actions(r.state()).contains(&suspend_action(&r, card)));

        let Some([extra, extra2]) = extra else {
            let manual = manual_suspend(&r, card);
            assert!(!legal_actions(r.state()).contains(&manual));
            assert!(r.act(manual).is_err());
            assert_eq!(r.state().objects[&card].zone, Zone::Hand);
            assert!(!r.state().objects[&swamp].tapped);
            assert_eq!(payment_pool(&r).total(), 0);

            // The card is the whole hand, so the discard is paid without a prompt.
            r.act(mana_ability(&r, skirge))
                .expect("outside Suspend the Familiar can discard the card");
            assert!(!matches!(r.state().waiting_for, WaitingFor::PayCost { .. }));
            assert_eq!(r.state().objects[&card].zone, Zone::Graveyard);
            assert_eq!(payment_pool(&r).count_color(ManaType::Black), 1);
            continue;
        };

        let mut canceled = GameRunner::from_state(r.state().clone());
        open_manual_suspend(&mut canceled, card, "{1}{B}");
        canceled
            .act(GameAction::CancelCast)
            .expect("cancel before using a mana source");
        assert!(canceled.state().pending_cast.is_none());
        canceled.act(mana_ability(&canceled, skirge)).unwrap();
        assert!(
            discard_choices(&canceled).contains(&card),
            "cancel releases the held occurrence"
        );

        open_manual_suspend(&mut r, card, "{1}{B}");
        r.act(mana_ability(&r, skirge))
            .expect("a distinct copy pays the Familiar");
        assert_eq!(discard_choices(&r), &[extra, extra2]);
        assert!(
            r.act(choose_card(card)).is_err(),
            "the same-name held card can't be submitted"
        );
        assert_eq!(discard_choices(&r), &[extra, extra2]);
        assert_eq!(payment_pool(&r).total(), 0);
        r.act(choose_card(extra))
            .expect("discard the distinct occurrence");
        tap_land(&mut r, swamp);
        assert_eq!(payment_pool(&r).count_color(ManaType::Black), 2);

        let mut stale = GameRunner::from_state(r.state().clone());
        stale
            .state_mut()
            .objects
            .get_mut(&card)
            .unwrap()
            .bump_incarnation();
        assert!(
            stale.act(GameAction::PassPriority).is_err(),
            "the prior hand occurrence cannot confirm"
        );
        assert_eq!(stale.state().objects[&card].zone, Zone::Hand);
        assert_eq!(payment_pool(&stale).count_color(ManaType::Black), 2);

        let finished = r
            .act(GameAction::PassPriority)
            .expect("spend the two eligible units");
        check_suspend_delivery(&r, card, 3);
        assert_eq!(r.state().objects[&extra].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&extra2].zone, Zone::Hand);
        assert_eq!(payment_pool(&r).total(), 0);
        assert_counter_event(&finished.events, card, 3);
    }
}

/// CR 118.3: two discard producers share the same expendable hand cards.
#[test]
fn suspend_payment_witness_counts_distinct_discards_and_certifies_completion() {
    for spare_count in [1, 2] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let sources = [familiar(&mut s), familiar(&mut s)];
        let card = sentence(&mut s);
        let spares: Vec<_> = (0..spare_count).map(|_| sentence(&mut s)).collect();
        let mut r = s.build();
        let manual = manual_suspend(&r, card);
        if spare_count == 1 {
            assert!(restriction_alone(&r, P0, card));
            assert!(!legal_actions(r.state()).contains(&manual));
            assert!(r.act(manual).is_err());
            continue;
        }

        open_manual_suspend(&mut r, card, "{1}{B}");
        let first = mana_ability(&r, sources[0]);
        assert!(witness_payment_continuation(r.state(), &first).is_some());
        r.act(first).unwrap();
        assert!(discard_choices(&r).contains(&spares[0]));
        assert!(!discard_choices(&r).contains(&card));
        r.act(choose_card(spares[0])).unwrap();
        // CR 701.9b + CR 400.2: the held card is not discardable, so the last
        // spare is the whole discardable hand and pays without a prompt.
        r.act(mana_ability(&r, sources[1])).unwrap();
        assert!(!matches!(r.state().waiting_for, WaitingFor::PayCost { .. }));
        assert_eq!(r.state().objects[&spares[1]].zone, Zone::Graveyard);
        assert_eq!(r.state().objects[&card].zone, Zone::Hand);
        let confirm = GameAction::PassPriority;
        let actions = payment_candidates(&r);
        let batch = witness_payment_continuations(r.state(), &actions);
        let certificate = batch.successors[actions
            .iter()
            .position(|action| *action == confirm)
            .unwrap()]
        .as_ref()
        .expect("actual stackless completion certifies the confirmation");
        let simulated = GameRunner::from_state(certificate.state.clone());
        check_suspend_delivery(&simulated, card, 3);
        assert_counter_event(&certificate.trace.events, card, 3);

        let finished = r.act(confirm).unwrap();
        check_suspend_delivery(&r, card, 3);
        assert_counter_event(&finished.events, card, 3);
        assert_eq!(payment_pool(&r).total(), 0);
        assert!(spares
            .iter()
            .all(|spare| r.state().objects[spare].zone == Zone::Graveyard));
    }
}

fn payment_candidates(r: &GameRunner) -> Vec<GameAction> {
    candidate_actions(r.state())
        .into_iter()
        .map(|candidate| candidate.action)
        .collect()
}

#[test]
fn suspend_payment_can_reveal_the_held_talisman_to_metalworker() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let metalworker = s.add_creature_from_oracle(P0, "Metalworker", 1, 2,
        "{T}: Reveal any number of artifact cards in your hand. Add {C}{C} for each card revealed this way.")
        .as_artifact().id();
    let card = s.add_artifact_to_hand_from_oracle(P0, "Sol Talisman",
        "Suspend 3—{1} (Rather than cast this card from your hand, pay {1} and exile it with three time counters on it. At the beginning of your upkeep, remove a time counter. When the last is removed, you may cast it without paying its mana cost.)\n{T}: Add {C}{C}.")
        .with_mana_cost(ManaCost::NoCost).id();
    let mut r = s.build();
    open_manual_suspend(&mut r, card, "{1}");
    let action = mana_ability(&r, metalworker);
    assert!(
        witness_payment_continuation(r.state(), &action).is_some(),
        "the Metalworker action has a certified path to Suspend completion"
    );
    r.act(action).expect("Metalworker opens its reveal prompt");
    let WaitingFor::RevealChoice {
        cards, player: P0, ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected the actual reveal choice, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(cards, &[card]);
    let mut empty = GameRunner::from_state(r.state().clone());
    empty
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("reveal zero cards");
    assert_eq!(payment_pool(&empty).total(), 0);
    assert!(empty.act(GameAction::PassPriority).is_err());

    let reveal = r.act(choose_card(card)).unwrap();
    assert!(reveal.events.iter().any(
        |event| matches!(event, GameEvent::CardsRevealed { card_ids, .. } if card_ids == &[card])
    ));
    assert_eq!(payment_pool(&r).count_color(ManaType::Colorless), 2);
    r.act(GameAction::PassPriority).unwrap();
    check_suspend_delivery(&r, card, 3);
    assert_eq!(payment_pool(&r).count_color(ManaType::Colorless), 1);
}

/// CR 605.3a + CR 702.62a: the Guide can fund the hand action from its own hand zone.
#[test]
fn suspend_payment_offers_a_hand_source_even_above_the_witness_limit() {
    for islands in [0, 63] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let lands: Vec<_> = (0..islands)
            .map(|_| s.add_basic_land(P0, ManaColor::Blue))
            .collect();
        let card = gargadon(&mut s);
        let guide = s
            .add_creature_to_hand_from_oracle(
                P0,
                "Simian Spirit Guide",
                2,
                2,
                "Exile this card from your hand: Add {R}.",
            )
            .id();
        let mut r = s.build();
        let card_incarnation = r.state().objects[&card].incarnation;
        let guide_incarnation = r.state().objects[&guide].incarnation;
        let undo = GameRunner::from_state(r.state().clone());
        assert_eq!(undo.state().objects[&card].zone, Zone::Hand);
        assert_eq!(undo.state().objects[&guide].zone, Zone::Hand);
        open_manual_suspend(&mut r, card, "{R}");
        let guide_action = mana_ability(&r, guide);
        let actions = payment_candidates(&r);
        let batch = witness_payment_continuations(r.state(), &actions);
        if islands > 0 {
            assert_eq!(
                actions
                    .iter()
                    .filter(|action| **action != GameAction::CancelCast)
                    .count(),
                65
            );
            assert_eq!(
                batch.status,
                PaymentContinuationBatchStatus::Indeterminate(
                    PaymentContinuationIndeterminate::OverRootCapacity
                )
            );
            assert!(batch.successors.iter().all(Option::is_none));
        } else {
            let guide_index = actions
                .iter()
                .position(|action| action == &guide_action)
                .unwrap();
            assert!(batch.successors[guide_index].is_some());
        }
        assert!(
            r.act(GameAction::PassPriority).is_err(),
            "unfunded confirmation never finishes"
        );
        r.act(GameAction::CancelCast)
            .expect("cancel before committing a mana source");
        for (id, incarnation) in [(card, card_incarnation), (guide, guide_incarnation)] {
            assert_eq!(r.state().objects[&id].zone, Zone::Hand);
            assert_eq!(r.state().objects[&id].incarnation, incarnation);
            assert!(r.state().objects[&id].counters(Reader::Outside).is_empty());
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert!(r.state().pending_cast.is_none());
        assert_eq!(payment_pool(&r).total(), 0);

        open_manual_suspend(&mut r, card, "{R}");
        r.act(mana_ability(&r, guide)).unwrap();
        assert_eq!(payment_pool(&r).count_color(ManaType::Red), 1);
        assert_eq!(r.state().objects[&guide].zone, Zone::Exile);
        assert!(r.state().objects[&guide]
            .counters(Reader::Outside)
            .is_empty());
        let finished = r.act(GameAction::PassPriority).unwrap();
        check_suspend_delivery(&r, card, 10);
        assert_counter_event(&finished.events, card, 10);
        assert_eq!(payment_pool(&r).total(), 0);
        assert!(lands.iter().all(|land| !r.state().objects[land].tapped));
    }
}

/// CR 605.3a + CR 702.62a: a legal mana payment can lie beyond the AI's sacrifice shortlist.
#[test]
fn suspend_sacrifice_payment_can_use_a_choice_beyond_the_search_pool() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    // Stage the battlefield after Murder destroys a Hangarback Walker with
    // twelve counters, and Soldevi Adnate has since entered and untapped.
    let thopters: Vec<_> = (0..12)
        .map(|_| {
            s.add_creature(P0, "Thopter", 1, 1)
                .as_artifact_creature()
                .with_subtypes(vec!["Thopter"])
                .from_oracle_text_with_keywords(&["Flying"], "Flying")
                .with_mana_cost(ManaCost::NoCost)
                .id()
        })
        .collect();
    let adnate = s.add_real_card(P0, "Soldevi Adnate", Zone::Battlefield, db);
    let card = sentence(&mut s);
    let mut r = s.build();
    for id in &thopters {
        r.state_mut().objects.get_mut(id).unwrap().is_token = true;
    }
    window(&mut r, P0, Phase::PreCombatMain);
    assert_eq!(payment_pool(&r).total(), 0, "reach: no floating mana");

    let manual = manual_suspend(&r, card);
    let mut unpayable = GameRunner::from_state(r.state().clone());
    unpayable
        .state_mut()
        .objects
        .get_mut(&adnate)
        .unwrap()
        .tapped = true;
    assert!(restriction_alone(&unpayable, P0, card));
    assert!(!legal_actions(unpayable.state()).contains(&manual));
    assert!(unpayable.act(manual.clone()).is_err());

    let offered = legal_actions(r.state()).contains(&manual);
    let opened = r
        .act(manual)
        .expect("Suspend can be paid by sacrificing the thirteenth choice");
    assert!(offered, "the payable Manual Suspend is offered");
    assert!(matches!(
        opened.waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);
    assert_eq!(
        r.state().pending_cast.as_ref().expect("payment root").cost,
        parse_mtgjson_mana_cost("{1}{B}"),
    );

    let produce = mana_ability(&r, adnate);
    r.act(produce).expect("activate Adnate during payment");
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        choices,
        count: 1,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected Adnate's sacrifice choice, got {:?}",
            r.state().waiting_for
        );
    };
    assert_eq!(choices.len(), 13);
    assert_eq!(&choices[..12], thopters.as_slice());
    assert_eq!(choices[12], adnate, "the only payable choice is last");
    r.act(choose_card(adnate))
        .expect("Adnate can sacrifice itself");
    assert_eq!(r.state().objects[&adnate].zone, Zone::Graveyard);
    assert_eq!(payment_pool(&r).count_color(ManaType::Black), 2);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    let finished = r.act(GameAction::PassPriority).expect("pay {1}{B}");
    assert_eq!(payment_pool(&r).total(), 0);
    check_suspend_delivery(&r, card, 3);
    assert_counter_event(&finished.events, card, 3);
}

/// CR 106.6: restricted blue from Guidelight and Omen doesn't pay Suspend; Hydraulic's does.
#[test]
fn only_restrictions_covering_special_actions_can_fund_suspend() {
    for (name, oracle, payable) in [
        (
            "Omen Hawker",
            "{T}: Add {C}{U}. Spend this mana only to activate abilities.",
            false,
        ),
        (
            "Guidelight Optimizer",
            "{T}: Add {U}. Spend this mana only to cast an artifact spell or activate an ability.",
            false,
        ),
        (
            "Hydraulic Helper",
            "Defender\n{T}: Add {U}. This mana can't be spent to cast a nonartifact spell.",
            true,
        ),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let producer = s.add_creature_from_oracle(P0, name, 2, 3, oracle).id();
        let key = s
            .add_artifact_from_oracle(P0, "Voltaic Key", "{1}, {T}: Untap target artifact.")
            .id();
        let card = spell(&mut s, P0, "Ancestral Vision", false, "", ANCESTRAL_VISION);
        let mut r = s.build();
        assert!(restriction_alone(&r, P0, card));
        let auto = suspend_action(&r, card);
        let manual = manual_suspend(&r, card);
        assert_eq!(legal_actions(r.state()).contains(&auto), payable, "{name}");
        if payable {
            let result = r
                .act(auto)
                .expect("Hydraulic's prohibition only applies to casting");
            check_suspend_delivery(&r, card, 4);
            assert_counter_event(&result.events, card, 4);
            assert!(r.state().objects[&producer].tapped);
            assert_eq!(payment_pool(&r).total(), 0);
        } else {
            let mut paid_activation = GameRunner::from_state(r.state().clone());
            assert_eq!(payment_pool(&paid_activation).total(), 0);
            paid_activation
                .act(mana_ability(&paid_activation, producer))
                .expect("the restricted mana source actually produces mana");
            assert!(paid_activation.state().objects[&producer].tapped);
            assert_eq!(
                payment_pool(&paid_activation).count_color(ManaType::Blue),
                1
            );
            let produced = payment_pool(&paid_activation).total();
            let outcome = paid_activation
                .activate(key, 0)
                .target_object(key)
                .resolve();
            assert!(matches!(
                outcome.final_waiting_for(),
                WaitingFor::Priority { player: P0 }
            ));
            assert_eq!(payment_pool(&paid_activation).total(), produced - 1);
            assert!(!paid_activation.state().objects[&key].tapped);
            assert!(paid_activation.state().stack.is_empty());

            assert!(!legal_actions(r.state()).contains(&manual));
            assert!(r.act(auto).is_err());
            assert!(r.act(manual).is_err());
            assert!(!r.state().objects[&producer].tapped);
            assert_eq!(r.state().objects[&card].zone, Zone::Hand);
        }
    }
}

#[test]
fn suspend_manual_confirmation_leaves_legacy_activation_mana_unspent() {
    use engine::types::mana::{ManaRestriction, ManaUnit};
    let legacy: ManaRestriction = serde_json::from_value(serde_json::json!({
        "OnlyForTypeSpellsOrAbilities": { "spell_type": "Artifact", "ability": "Any" }
    }))
    .expect("decode the legacy restriction");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let card = sentence(&mut s);
    let skirge = familiar(&mut s);
    let spare = sentence(&mut s);
    let swamp = s.add_basic_land(P0, ManaColor::Black);
    let beacon = s
        .add_artifact_from_oracle(P0, "Voltaic Key", "{1}, {T}: Untap target artifact.")
        .id();
    let mut r = s.build();
    let denied = r
        .state_mut()
        .add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![legacy]),
        )
        .expect("add and stamp the legacy unit");

    let mut can_activate = GameRunner::from_state(r.state().clone());
    can_activate
        .act(GameAction::ActivateAbility {
            source_id: beacon,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a real activation accepts the legacy unit");
    assert!(can_activate.state().objects[&beacon].tapped);
    assert_eq!(payment_pool(&can_activate).total(), 0);
    assert!(!can_activate.state().stack.is_empty());

    open_manual_suspend(&mut r, card, "{1}{B}");
    assert!(r
        .act(GameAction::SpendPoolMana {
            pip_id: denied.pip_id
        })
        .is_err());
    tap_land(&mut r, swamp);
    assert!(
        r.act(GameAction::PassPriority).is_err(),
        "one eligible mana and one denied mana are insufficient"
    );
    // CR 701.9b + CR 400.2: the spare is the only discardable card (the
    // suspended card is held), so the discard is paid without a prompt.
    r.act(mana_ability(&r, skirge)).unwrap();
    assert_eq!(r.state().objects[&spare].zone, Zone::Graveyard);
    let result = r.act(GameAction::PassPriority).unwrap();
    check_suspend_delivery(&r, card, 3);
    assert_counter_event(&result.events, card, 3);
    assert_eq!(payment_pool(&r).total(), 1);
    assert_eq!(
        payment_pool(&r).units().next().unwrap().pip_id,
        denied.pip_id
    );
}

#[test]
fn suspend_does_not_use_creature_spell_spend_as() {
    use engine::types::mana::ManaUnit;
    for orrery in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.add_creature_from_oracle(P0, "Vizier of the Menagerie", 3, 4,
            "You may look at the top card of your library any time.\nYou may cast creature spells from the top of your library.\nYou can spend mana of any type to cast creature spells.");
        let source = orrery.then(|| s.add_artifact_from_oracle(P0, "Chromatic Orrery",
            "You may spend mana as though it were mana of any color.\n{T}: Add {C}{C}{C}{C}{C}.\n{5}, {T}: Draw a card for each color among permanents you control.").id());
        let card = gargadon(&mut s);
        let goblin = s
            .add_creature_to_hand_from_oracle(P0, "Raging Goblin", 1, 1, "Haste")
            .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
            .id();
        let mut r = s.build();
        if let Some(id) = source {
            r.state_mut().objects.get_mut(&id).unwrap().tapped = true;
        }
        r.state_mut()
            .add_mana_to_pool(
                P0,
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            )
            .unwrap();
        if orrery {
            let action = suspend_action(&r, card);
            assert!(legal_actions(r.state()).contains(&action));
            r.act(action).expect("board-wide spend-as pays Suspend");
            check_suspend_delivery(&r, card, 10);
        } else {
            assert_eq!(readings(&r, card), [false, false, true]);
            r.cast(goblin)
                .resolve()
                .assert_zone(&[goblin], Zone::Battlefield);
            assert_eq!(payment_pool(&r).total(), 0);
        }
    }
}

/// CR 111.10h + CR 106.6: the Powerstone producer covers Suspend's generic mana.
#[test]
fn powerstone_mana_can_pay_the_generic_suspend_cost() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let swamp = s.add_basic_land(P0, ManaColor::Black);
    let printed_ability = engine::game::effects::token::predefined_token_abilities("Powerstone")
        .pop()
        .expect("Powerstone has a real token-catalog mana ability");
    let powerstone = s
        .add_creature(P0, "Powerstone", 0, 0)
        .as_artifact()
        .with_ability_definition(printed_ability)
        .id();
    let card = sentence(&mut s);
    let mut r = s.build();
    let action = suspend_action(&r, card);
    assert!(legal_actions(r.state()).contains(&action));
    let finished = r.act(action).expect("Swamp and Powerstone pay {1}{B}");
    check_suspend_delivery(&r, card, 3);
    assert_counter_event(&finished.events, card, 3);
    assert!(r.state().objects[&swamp].tapped);
    assert!(r.state().objects[&powerstone].tapped);
    assert_eq!(payment_pool(&r).total(), 0);
}

/// CR 116.2f + CR 119.4: K'rrik pays a Suspend cost with life even under
/// Yasharn's prohibition, which still applies to a real spell.
#[test]
fn suspend_can_pay_life_under_yasharn_with_krrik() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::ShardChoice;

    let db = crate::support::shared_card_db().expect("card fixture database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(P0, "K'rrik, Son of Yawgmoth", Zone::Battlefield, db);
    let yasharn = s.add_real_card(P1, "Yasharn, Implacable Earth", Zone::Battlefield, db);
    let lands = [
        s.add_real_card(P0, "Wastes", Zone::Battlefield, db),
        s.add_real_card(P0, "Wastes", Zone::Battlefield, db),
    ];
    let ordinary = s.add_real_card(P0, "Blood Artist", Zone::Hand, db);
    let card = s
        .add_spell_to_hand_from_oracle(
            P0,
            "Living End",
            false,
            "Suspend 3—{2}{B}{B}\nEach player exiles all creature cards from their graveyard, then sacrifices all creatures they control, then puts all cards they exiled this way onto the battlefield.",
        )
        .with_mana_cost(ManaCost::NoCost)
        .id();
    let mut r = s.build();
    for land in lands {
        tap_land(&mut r, land);
    }
    let life = r.state().players[0].life;
    assert_eq!(payment_pool(&r).total(), 2);
    assert_eq!(payment_pool(&r).count_color(ManaType::Colorless), 2);
    let cast = GameAction::CastSpell {
        object_id: ordinary,
        card_id: r.state().objects[&ordinary].card_id,
        targets: Vec::new(),
        payment_mode: CastPaymentMode::Auto,
    };
    let mut prohibited = GameRunner::from_state(r.state().clone());
    assert!(!can_cast_object_now(prohibited.state(), P0, ordinary));
    assert!(prohibited.act(cast.clone()).is_err());
    assert_eq!(prohibited.state().objects[&ordinary].zone, Zone::Hand);
    let mut permitted = GameRunner::from_state(r.state().clone());
    engine::game::zones::move_to_zone(
        permitted.state_mut(),
        yasharn,
        Zone::Graveyard,
        &mut Vec::new(),
    );
    window(&mut permitted, P0, Phase::PreCombatMain);
    assert!(can_cast_object_now(permitted.state(), P0, ordinary));
    let announced = permitted
        .act(cast)
        .expect("without Yasharn, K'rrik pays for Blood Artist");
    assert!(matches!(
        announced.waiting_for,
        WaitingFor::PhyrexianPayment { player: P0, ref shards, .. } if shards.len() == 1
    ));
    permitted
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .expect("pay {B} with 2 life");
    assert_eq!(permitted.state().objects[&ordinary].zone, Zone::Stack);
    assert_eq!(permitted.state().players[0].life, life - 2);
    assert_eq!(payment_pool(&permitted).total(), 1);

    let action = suspend_action(&r, card);
    let offered = legal_actions(r.state()).contains(&action);
    let announced = r
        .act(action)
        .expect("Yasharn does not prohibit paying life to Suspend");
    assert!(offered);
    assert!(matches!(
        announced.waiting_for,
        WaitingFor::PhyrexianPayment { player: P0, ref shards, .. } if shards.len() == 2
    ));
    assert_eq!(r.state().players[0].life, life);
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);
    let finished = r
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife; 2],
        })
        .expect("pay {2} and 4 life for Suspend");
    assert_eq!(r.state().players[0].life, life - 4);
    assert_eq!(payment_pool(&r).total(), 0);
    check_suspend_delivery(&r, card, 3);
    assert_counter_event(&finished.events, card, 3);
}

/// CR 119.4 + CR 603.3: Life lost to a manual Suspend payment triggers Vilis.
#[test]
fn manual_suspend_life_payment_triggers_vilis() {
    use engine::types::game_state::{ShardChoice, StackEntryKind};

    let db = crate::support::shared_card_db().expect("card fixture database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(P0, "K'rrik, Son of Yawgmoth", Zone::Battlefield, db);
    let vilis = s.add_real_card(P0, "Vilis, Broker of Blood", Zone::Battlefield, db);
    let wastes = s.add_real_card(P0, "Wastes", Zone::Battlefield, db);
    let card = s.add_real_card(P0, "Suspended Sentence", Zone::Hand, db);
    let plains = s.add_real_card(P0, "Plains", Zone::Library, db);
    let island = s.add_real_card(P0, "Island", Zone::Library, db);
    let mut r = s.build();
    let life = r.state().players[0].life;
    assert_eq!(payment_pool(&r).total(), 0);

    let opened = r
        .act(manual_suspend(&r, card))
        .expect("Manual Suspend opens the mana window");
    assert!(matches!(
        opened.waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(r.state().objects[&card].zone, Zone::Hand);

    let mut events = opened.events;
    let tapped = r.act(mana_ability(&r, wastes)).expect("tap Wastes for {C}");
    events.extend(tapped.events);
    assert!(r.state().objects[&wastes].tapped);
    assert_eq!(payment_pool(&r).count_color(ManaType::Colorless), 1);

    let choice = r
        .act(GameAction::PassPriority)
        .expect("confirm manual mana payment");
    assert!(matches!(
        choice.waiting_for,
        WaitingFor::PhyrexianPayment { player: P0, spell_object, ref shards }
            if spell_object == card && shards.len() == 1
    ));
    events.extend(choice.events);
    assert_eq!(r.state().players[0].life, life);
    assert!(r.state().stack.is_empty());

    let finished = r
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .expect("spend one mana and two life to Suspend");
    events.extend(finished.events);
    assert_eq!(r.state().players[0].life, life - 2);
    assert_eq!(payment_pool(&r).total(), 0);
    assert_eq!(r.state().objects[&card].zone, Zone::Exile);
    assert_eq!(
        r.state().objects[&card].counters(Reader::Outside)[&CounterType::Time],
        3
    );
    assert_counter_event(&events, card, 3);

    let stack = &r.state().stack;
    assert_eq!(stack.len(), 1, "Vilis's life-loss trigger is on the stack");
    assert!(matches!(
        stack[0].kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if source_id == vilis
    ));
    for drawn in [plains, island] {
        assert_eq!(r.state().objects[&drawn].zone, Zone::Library);
    }
    r.resolve_top();
    check_suspend_delivery(&r, card, 3);
    for drawn in [plains, island] {
        assert_eq!(r.state().objects[&drawn].zone, Zone::Hand);
    }
}
