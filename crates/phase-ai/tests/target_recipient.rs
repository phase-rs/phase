//! Who the AI points a multi-part effect at: the target slot is read for what
//! each instruction does to the object or player that fills it (CR 608.2c). Also
//! whether it casts or activates at all when no recipient gains anything, how it
//! casts a bestow card, and which duplicate legend it keeps.
//!
//! Every row reaches its prompt through a real cast, activation or trigger and
//! first checks that the engine offers both the good and the bad target. Hard
//! and VeryHard take the top-ranked candidate, so they must agree on every seed;
//! Medium samples by design, so there the ranking is asserted. Search runs in
//! measurement mode, which has no wall-clock limit. Rows that count right picks
//! hold at every seed at all three levels.
//!
//! Oracle text verbatim from MTGJSON.

use engine::ai_support::{legal_actions, AiDecisionContract};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{TargetFilter, TargetRef, TypeFilter, TypedFilter};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, CastingVariant, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use phase_ai::config::{create_config, AiDifficulty, Platform};
use phase_ai::search::{choose_action, choose_action_with_session_diagnostic};
use phase_ai::session::AiSession;
use rand::rngs::SmallRng;
use rand::SeedableRng;

const P2: PlayerId = PlayerId(2);
const SEEDS: std::ops::Range<u64> = 0..10;

const PATH_TO_EXILE: &str = "Exile target creature. Its controller may search their library for a basic land card, put that card onto the battlefield tapped, then shuffle.";
const GHOST_QUARTER: &str = "{T}: Add {C}.\n{T}, Sacrifice this land: Destroy target land. Its controller may search their library for a basic land card, put it onto the battlefield, then shuffle.";
const DEATH_BY_DRAGONS: &str =
    "Each player other than target player creates a 5/5 red Dragon creature token with flying.";
const GITAXIAN_PROBE: &str =
    "({U/P} can be paid with either {U} or 2 life.)\nLook at target player's hand.\nDraw a card.";
const PEEK: &str = "Look at target player's hand.\nDraw a card.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const THREATEN: &str = "Untap target creature and gain control of it until end of turn. That creature gains haste until end of turn. (It can attack and {T} this turn.)";
const ZEALOUS_CONSCRIPTS: &str = "Haste\nWhen this creature enters, gain control of target permanent until end of turn. Untap that permanent. It gains haste until end of turn.";
const COERCIVE_RECRUITER: &str = "Whenever this creature or another Pirate you control enters, gain control of target creature until end of turn. Untap that creature. Until end of turn, it gains haste and becomes a Pirate in addition to its other types.";
const SLAVE_OF_BOLAS: &str = "Gain control of target creature. Untap that creature. It gains haste until end of turn. Sacrifice it at the beginning of the next end step.";
const TORMODS_CRYPT: &str = "{T}, Sacrifice this artifact: Exile target player's graveyard.";
const MALANTHROPE: &str = "Flying\nScavenge the Dead — When this creature enters, exile target player's graveyard. Put a +1/+1 counter on this creature for each creature card exiled this way.";
const CONSUME_STRENGTH: &str = "Target creature gets +2/+2 until end of turn. Another target creature gets -2/-2 until end of turn.";
const BANISHING_STROKE: &str = "Put target artifact, creature, or enchantment on the bottom of its owner's library.\nMiracle {W} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const PLAN_FOR_ALL_OUTCOMES: &str = "When this enchantment enters, the owner of up to one other target nonland permanent puts it on their choice of the top or bottom of their library.\nWhenever you cast your first noncreature spell each turn, empower Jace 1. (Put a loyalty counter on a Jace token you control. If you don't control one, first create a blue Jace planeswalker token with \"[−1]: Surveil 1\" and \"[−3]: Draw a card.\")";
const POLITICAL_TRICKERY: &str = "Exchange control of target land you control and target land an opponent controls. (This effect lasts indefinitely.)";
const MINDSLAVER: &str = "{4}, {T}, Sacrifice Mindslaver: You control target player during that player's next turn. (You see all cards that player could see and make all decisions for them.)";
const EXTRACT: &str =
    "Search target player's library for a card and exile it. Then that player shuffles.";
const FERTILID: &str = "This creature enters with two +1/+1 counters on it.\n{1}{G}, Remove a +1/+1 counter from this creature: Target player searches their library for a basic land card, puts it onto the battlefield tapped, then shuffles.";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

/// P0's main phase with three mana of each colour floating and cards to draw.
fn board(players: u8) -> GameScenario {
    let mut sc = GameScenario::new_n_player(players, 42);
    sc.at_phase(Phase::PreCombatMain);
    for seat in 0..players {
        sc.with_library_top(PlayerId(seat), &["Card A", "Card B", "Card C"]);
    }
    let pool = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ]
    .into_iter()
    .flat_map(|color| {
        std::iter::repeat_with(move || ManaUnit::new(color, ObjectId(0), false, vec![])).take(3)
    })
    .collect();
    sc.with_mana_pool(P0, pool);
    sc
}

fn sorcery(sc: &mut GameScenario, name: &str, text: &str, mana_cost: ManaCost) -> ObjectId {
    sc.add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(mana_cost)
        .id()
}

fn instant(sc: &mut GameScenario, name: &str, text: &str, mana_cost: ManaCost) -> ObjectId {
    sc.add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(mana_cost)
        .id()
}

/// Announces the cast and passes priority until P0 is asked for a target.
fn cast(sc: GameScenario, card: ObjectId, tapped: &[ObjectId]) -> GameState {
    let mut runner = sc.build();
    for id in tapped {
        runner.state_mut().objects.get_mut(id).unwrap().tapped = true;
    }
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast announces");
    to_target_prompt(runner)
}

fn activate(sc: GameScenario, source: ObjectId, ability_index: usize) -> GameState {
    let mut runner = sc.build();
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation announces");
    to_target_prompt(runner)
}

fn to_target_prompt(mut runner: GameRunner) -> GameState {
    for _ in 0..10 {
        match runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                return runner.state().clone()
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            ref prompt => panic!("unexpected prompt {prompt:?}"),
        }
    }
    panic!("no target prompt: {:?}", runner.state().waiting_for);
}

fn object(id: ObjectId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    }
}

fn player(id: PlayerId) -> GameAction {
    GameAction::ChooseTarget {
        target: Some(TargetRef::Player(id)),
    }
}

/// The AI answers P0's prompt with one of `good`, although `bad` is offered too.
fn assert_picks(row: &str, state: &GameState, good: &[GameAction], bad: &[GameAction]) {
    let offered = legal_actions(state);
    for action in good.iter().chain(bad) {
        assert!(
            offered.contains(action),
            "{row}: {action:?} is not offered: {offered:?}"
        );
    }
    for difficulty in [AiDifficulty::Hard, AiDifficulty::VeryHard] {
        for seed in SEEDS {
            let config = create_config(difficulty, Platform::Native).into_measurement(seed);
            let chosen = choose_action(state, P0, &config, &mut SmallRng::seed_from_u64(seed))
                .expect("the AI answers its prompt");
            assert!(
                good.contains(&chosen),
                "{row}: {difficulty:?} seed {seed} chose {chosen:?}, not one of {good:?}"
            );
        }
    }

    let config = create_config(AiDifficulty::Medium, Platform::Native).into_measurement(0);
    let receipt = choose_action_with_session_diagnostic(
        state,
        &config,
        &mut SmallRng::seed_from_u64(0),
        &AiSession::arc_from_game(state),
        &AiDecisionContract::issue(state, P0),
    )
    .receipt
    .expect("diagnostic receipt");
    let mut top = receipt
        .candidates
        .iter()
        .filter(|candidate| candidate.is_top_ranked)
        .map(|candidate| &candidate.action)
        .peekable();
    assert!(top.peek().is_some(), "{row}: Medium ranks its candidates");
    for action in top {
        assert!(
            good.contains(action),
            "{row}: Medium ranks {action:?} first, not one of {good:?}"
        );
    }
}

/// T1. The land goes to the exiled creature's controller, so it is no reason to
/// exile the AI's own creature.
#[test]
fn path_to_exile_takes_the_opposing_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
    let opposing = sc.add_creature(P1, "Rumbling Baloth", 4, 4).id();
    let path = instant(
        &mut sc,
        "Path to Exile",
        PATH_TO_EXILE,
        cost(0, &[ManaCostShard::White]),
    );
    let state = cast(sc, path, &[]);
    assert_picks("Path", &state, &[object(opposing)], &[object(own)]);
}

/// T1, the activated land form.
#[test]
fn ghost_quarter_takes_the_opposing_land() {
    let mut sc = board(2);
    let own = sc.add_basic_land(P0, ManaColor::Green);
    let opposing = sc.add_basic_land(P1, ManaColor::Red);
    let quarter = sc
        .add_land_from_oracle(P0, "Ghost Quarter", GHOST_QUARTER)
        .id();
    let state = activate(sc, quarter, 1);
    assert_picks("Ghost Quarter", &state, &[object(opposing)], &[object(own)]);
}

/// T2. The target is the one player who gets no Dragon.
#[test]
fn death_by_dragons_never_leaves_the_caster_without_a_dragon() {
    let mut sc = board(3);
    let dragons = sorcery(
        &mut sc,
        "Death by Dragons",
        DEATH_BY_DRAGONS,
        cost(4, &[ManaCostShard::Red, ManaCostShard::Red]),
    );
    let state = cast(sc, dragons, &[]);
    assert_picks(
        "Death by Dragons",
        &state,
        &[player(P1), player(P2)],
        &[player(P0)],
    );
}

/// T3. The caster draws whoever is targeted; only the look depends on the target.
#[test]
fn looking_at_a_hand_targets_the_opponent() {
    type AddSpell = fn(&mut GameScenario, &str, &str, ManaCost) -> ObjectId;
    let looks: [(AddSpell, _, _); 2] = [
        (sorcery, "Gitaxian Probe", GITAXIAN_PROBE),
        (instant, "Peek", PEEK),
    ];
    for (add, name, text) in looks {
        let mut sc = board(2);
        sc.with_cards_in_hand(P0, &["Own Card"]);
        sc.with_cards_in_hand(P1, &["Hidden Card"]);
        let look = add(&mut sc, name, text, cost(0, &[ManaCostShard::Blue]));
        let state = cast(sc, look, &[]);
        assert_picks(name, &state, &[player(P1)], &[player(P0)]);
    }
}

/// A searched card is a loss for the player whose library it leaves when it goes
/// to exile, and a gain when it goes onto the battlefield.
#[test]
fn extract_searches_the_opponents_library() {
    let mut sc = board(2);
    let extract = sorcery(&mut sc, "Extract", EXTRACT, cost(0, &[ManaCostShard::Blue]));
    let state = cast(sc, extract, &[]);
    assert_picks("Extract", &state, &[player(P1)], &[player(P0)]);
}

#[test]
fn fertilid_searches_the_ais_own_library() {
    let mut sc = board(2);
    let fertilid = sc
        .add_creature_from_oracle(P0, "Fertilid", 0, 0, FERTILID)
        .with_plus_counters(2)
        .id();
    let state = activate(sc, fertilid, 0);
    assert_picks("Fertilid", &state, &[player(P0)], &[player(P1)]);
}

/// T4. A steal spell is for the opponent's creature, in either printed order,
/// even when the AI's own creature is far bigger.
#[test]
fn steal_spells_take_the_opposing_creature() {
    for (name, text) in [("Act of Treason", ACT_OF_TREASON), ("Threaten", THREATEN)] {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
        let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let steal = sorcery(&mut sc, name, text, cost(2, &[ManaCostShard::Red]));
        let state = cast(sc, steal, &[]);
        assert_picks(name, &state, &[object(opposing)], &[object(own)]);
    }
}

/// T4. Untapping its own 1/1 is worth less to the AI than the opposing 2/2.
#[test]
fn a_steal_beats_untapping_an_own_small_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Llanowar Elves", 1, 1).id();
    let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let steal = sorcery(
        &mut sc,
        "Act of Treason",
        ACT_OF_TREASON,
        cost(2, &[ManaCostShard::Red]),
    );
    let state = cast(sc, steal, &[own]);
    assert_picks(
        "own tapped 1/1",
        &state,
        &[object(opposing)],
        &[object(own)],
    );
}

/// T4, the enters-the-battlefield forms.
#[test]
fn steal_triggers_take_the_opposing_creature() {
    for (name, text, (power, toughness), own_size, opposing_size) in [
        ("Zealous Conscripts", ZEALOUS_CONSCRIPTS, (3, 3), 5, 3),
        ("Coercive Recruiter", COERCIVE_RECRUITER, (4, 3), 6, 2),
    ] {
        let mut sc = board(2);
        let own = sc.add_creature(P0, "Own", own_size, own_size).id();
        let opposing = sc
            .add_creature(P1, "Opposing", opposing_size, opposing_size)
            .id();
        let creature = sc
            .add_creature_to_hand_from_oracle(P0, name, power, toughness, text)
            .with_mana_cost(cost(4, &[ManaCostShard::Red]))
            .id();
        let state = cast(sc, creature, &[]);
        assert_picks(name, &state, &[object(opposing)], &[object(own)]);
    }
}

/// T4b. The stolen creature is sacrificed at end of turn, so untapping an own
/// creature this way costs that creature.
#[test]
fn slave_of_bolas_takes_the_opposing_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
    let opposing = sc.add_creature(P1, "Llanowar Elves", 1, 1).id();
    let slave = sorcery(
        &mut sc,
        "Slave of Bolas",
        SLAVE_OF_BOLAS,
        cost(3, &[ManaCostShard::BlueRed, ManaCostShard::Black]),
    );
    let state = cast(sc, slave, &[own]);
    assert_picks(
        "Slave of Bolas",
        &state,
        &[object(opposing)],
        &[object(own)],
    );
}

/// T8a. An empty graveyard is not worth exiling, however strong its owner's board.
#[test]
fn tormods_crypt_takes_the_graveyard_with_cards_in_it() {
    let mut sc = board(3);
    sc.add_creature(P1, "Colossal Dreadmaw", 6, 6);
    sc.add_creature(P1, "Rumbling Baloth", 4, 4);
    for _ in 0..6 {
        sc.add_creature_to_graveyard(P2, "Grizzly Bears", 2, 2);
    }
    let crypt = sc
        .add_artifact_from_oracle(P0, "Tormod's Crypt", TORMODS_CRYPT)
        .id();
    let state = activate(sc, crypt, 0);
    assert_picks(
        "Tormod's Crypt",
        &state,
        &[player(P2)],
        &[player(P0), player(P1)],
    );
}

/// T8c. The counters come from either graveyard, so the opponent's is the one to exile.
#[test]
fn malanthrope_exiles_the_opponents_graveyard() {
    let mut sc = board(2);
    sc.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    sc.add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2);
    let malanthrope = sc
        .add_creature_to_hand_from_oracle(P0, "Malanthrope", 2, 2, MALANTHROPE)
        .with_mana_cost(cost(1, &[ManaCostShard::Green, ManaCostShard::Blue]))
        .id();
    let state = cast(sc, malanthrope, &[]);
    assert_picks("Malanthrope", &state, &[player(P1)], &[player(P0)]);
}

/// T9. Each half of the spell is read for its own slot.
#[test]
fn consume_strength_grows_its_own_and_shrinks_the_opposing_creature() {
    let mut sc = board(2);
    let big = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let small = sc.add_creature(P0, "Centaur Courser", 3, 3).id();
    let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let consume = instant(
        &mut sc,
        "Consume Strength",
        CONSUME_STRENGTH,
        cost(1, &[ManaCostShard::Black, ManaCostShard::Green]),
    );
    let state = cast(sc, consume, &[]);
    assert_picks(
        "+2/+2",
        &state,
        &[object(big), object(small)],
        &[object(opposing)],
    );

    let mut runner = GameRunner::from_state(state);
    runner.act(object(big)).expect("+2/+2 on the 4/4");
    let state = to_target_prompt(runner);
    assert_picks("-2/-2", &state, &[object(opposing)], &[object(small)]);
}

/// T12 guard. A tuck that can only hit the AI's own board takes the cheapest.
#[test]
fn banishing_stroke_at_an_own_board_gives_up_the_smallest_creature() {
    let mut sc = board(2);
    let small = sc.add_creature(P0, "Llanowar Elves", 1, 1).id();
    let big = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let stroke = instant(
        &mut sc,
        "Banishing Stroke",
        BANISHING_STROKE,
        cost(5, &[ManaCostShard::White]),
    );
    let state = cast(sc, stroke, &[]);
    assert_picks("Banishing Stroke", &state, &[object(small)], &[object(big)]);
}

/// T12 guard. "Up to one" with only own permanents to hit is declined.
#[test]
fn plan_for_all_outcomes_spares_the_ais_own_permanents() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let plan = sc
        .add_enchantment_to_hand_from_oracle(P0, "Plan for All Outcomes", PLAN_FOR_ALL_OUTCOMES)
        .with_mana_cost(cost(3, &[ManaCostShard::Blue]))
        .id();
    let state = cast(sc, plan, &[]);
    assert_picks(
        "Plan for All Outcomes",
        &state,
        &[GameAction::ChooseTarget { target: None }],
        &[object(own)],
    );
}

/// T12 guard. An exchange gives away the least valuable land.
#[test]
fn political_trickery_gives_away_the_worst_land() {
    let mut sc = board(2);
    let forest = sc.add_basic_land(P0, ManaColor::Green);
    let arbor = sc
        .add_creature(P0, "Dryad Arbor", 1, 1)
        .as_land()
        .as_creature()
        .with_plus_counters(4)
        .id();
    sc.add_basic_land(P1, ManaColor::Red);
    let trickery = sorcery(
        &mut sc,
        "Political Trickery",
        POLITICAL_TRICKERY,
        cost(2, &[ManaCostShard::Blue]),
    );
    let state = cast(sc, trickery, &[]);
    assert_picks(
        "Political Trickery",
        &state,
        &[object(forest)],
        &[object(arbor)],
    );
}

/// T12 guard. Controlling its own turn gives the AI nothing.
#[test]
fn mindslaver_never_takes_the_ais_own_turn() {
    let mut sc = board(2);
    let slaver = sc
        .add_artifact_from_oracle(P0, "Mindslaver", MINDSLAVER)
        .id();
    let state = activate(sc, slaver, 0);
    assert_picks("Mindslaver", &state, &[player(P1)], &[player(P0)]);
}

// ─── The form, permanent or activation the AI picks ─────────────────────────

const GLYPH_ELEMENTAL: &str = "Bestow {1}{W} (If you cast this card for its bestow cost, it's an Aura spell with enchant creature. It becomes a creature again if it's not attached.)\nLandfall — Whenever a land you control enters, put a +1/+1 counter on this permanent.\nEnchanted creature gets +1/+1 for each +1/+1 counter on this Aura.";
const EVERFLAME_EIDOLON: &str = "Bestow {2}{R} (If you cast this card for its bestow cost, it's an Aura spell with enchant creature. It becomes a creature again if it's not attached.)\n{R}: This creature gets +1/+0 until end of turn. If it's an Aura, enchanted creature gets +1/+0 until end of turn instead.\nEnchanted creature gets +1/+1.";
const HYPNOTIC_SIREN: &str = "Bestow {5}{U}{U} (If you cast this card for its bestow cost, it's an Aura spell with enchant creature. It becomes a creature again if it's not attached.)\nFlying\nYou control enchanted creature.\nEnchanted creature gets +1/+1 and has flying.";
const BLASTODERM: &str = "Shroud (This creature can't be the target of spells or abilities.)\nFading 3 (This creature enters with three fade counters on it. At the beginning of your upkeep, remove a fade counter from it. If you can't, sacrifice it.)";
const TANNUK: &str = "Other creatures you control have haste.\nArtifact cards and red creature cards in your hand have warp {2}{R}. (You may cast a card from your hand for its warp cost. Exile that permanent at the beginning of the next end step, then you may cast it from exile on a later turn.)";
const LIGHTNING_GREAVES: &str = "Equipped creature has haste and shroud. (It can't be the target of spells or abilities.)\nEquip {0}";
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";
const BECOME_THE_PILOT: &str = "Enchant noncommander creature\nYou control enchanted creature.\nEnchanted creature gets +2/+2 and can't be blocked unless it's attacking its owner or a permanent its owner controls.";
const SPIRIT_AWAY: &str = "Enchant creature\nYou control enchanted creature.\nEnchanted creature gets +2/+2 and has flying.";
const ANNEX: &str = "Enchant land (Target a land as you cast this. This card enters attached to that land.)\nYou control enchanted land.";
const CONFISCATE: &str = "Enchant permanent\nYou control enchanted permanent.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";
const SAHEELI: &str = "Whenever you cast a noncreature spell, create a 1/1 colorless Servo artifact creature token.\n[−2]: Target artifact you control becomes a copy of another target artifact or creature you control until end of turn, except it's an artifact in addition to its other types.";
const KIORA: &str = "When Kiora enters, draw two cards, then discard two cards.\nThreshold — Whenever Kiora attacks, if there are seven or more cards in your graveyard, you may create Scion of the Deep, a legendary 8/8 blue Octopus creature token.";
const SEEDSHARK: &str = "Flying\nWhenever you cast a noncreature spell, incubate X, where X is that spell's mana value. (Create an Incubator token with X +1/+1 counters on it and \"{2}: Transform this token.\" It transforms into a 0/0 Phyrexian artifact creature.)";
const LEGION_LEADERSHIP: &str =
    "Until end of turn, double target creature's power and it gains first strike.";
const RISE_FROM_THE_GRAVE: &str = "Put target creature card from a graveyard onto the battlefield under your control. That creature is a black Zombie in addition to its other colors and types.";
const UNCTUS: &str = "Other blue creatures you control have \"Whenever this creature becomes tapped, draw a card, then discard a card.\"\nOther artifact creatures you control get +1/+1.\n{U/P}: Until end of turn, target creature you control becomes a blue artifact in addition to its other colors and types. Activate only as a sorcery. ({U/P} can be paid with either {U} or 2 life.)";
const TANGLE_TUMBLER: &str = "Vigilance\n{3}, {T}: Put a +1/+1 counter on target creature.\nTap two untapped tokens you control: This Vehicle becomes an artifact creature until end of turn.";

const LEVELS: [AiDifficulty; 3] = [
    AiDifficulty::Medium,
    AiDifficulty::Hard,
    AiDifficulty::VeryHard,
];

/// P0's main phase with `lands` untapped basics.
fn land_board(color: ManaColor, lands: usize) -> GameScenario {
    let mut sc = GameScenario::new_n_player(2, 42);
    sc.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1] {
        sc.with_library_top(
            seat,
            &["Card A", "Card B", "Card C", "Card D", "Card E", "Card F"],
        );
    }
    for _ in 0..lands {
        sc.add_basic_land(P0, color);
    }
    sc
}

/// How many of `seeds` pick one of `wanted` for `player`, at Medium, Hard and VeryHard.
fn count_picks_for(
    state: &GameState,
    player: PlayerId,
    seeds: u64,
    wanted: &[GameAction],
) -> [u64; 3] {
    LEVELS.map(|difficulty| {
        (0..seeds)
            .filter(|&seed| {
                let config = create_config(difficulty, Platform::Native).into_measurement(seed);
                let chosen =
                    choose_action(state, player, &config, &mut SmallRng::seed_from_u64(seed))
                        .expect("the AI answers its prompt");
                wanted.contains(&chosen)
            })
            .count() as u64
    })
}

/// How many of `seeds` pick one of `wanted`, at Medium, Hard and VeryHard.
fn count_picks(state: &GameState, seeds: u64, wanted: &[GameAction]) -> [u64; 3] {
    count_picks_for(state, P0, seeds, wanted)
}

fn assert_offered(row: &str, state: &GameState, actions: &[GameAction]) {
    let offered = legal_actions(state);
    for action in actions {
        assert!(
            offered.contains(action),
            "{row}: {action:?} is not offered: {offered:?}"
        );
    }
}

/// One of `good` at every seed and level for `player`, although `bad` is offered too.
fn assert_always_for(
    row: &str,
    state: &GameState,
    player: PlayerId,
    seeds: u64,
    good: &[GameAction],
    bad: &[GameAction],
) {
    assert_offered(row, state, good);
    assert_offered(row, state, bad);
    assert_eq!(
        count_picks_for(state, player, seeds, good),
        [seeds; 3],
        "{row}: right picks at Medium, Hard and VeryHard"
    );
}

/// One of `good` at every seed and level, although `bad` is offered too.
fn assert_always(
    row: &str,
    state: &GameState,
    seeds: u64,
    good: &[GameAction],
    bad: &[GameAction],
) {
    assert_always_for(row, state, P0, seeds, good, bad);
}

fn cast_action(state: &GameState, card: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: card,
        card_id: state.objects[&card].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn activation(source: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// The state after P0 takes `actions` in turn.
fn after(state: &GameState, actions: &[GameAction]) -> GameState {
    let mut runner = GameRunner::from_state(state.clone());
    for action in actions {
        runner.act(action.clone()).expect("the action is legal");
    }
    runner.state().clone()
}

/// Passes priority until the stack is empty or P0 has a choice to make.
fn resolve_stack(state: GameState) -> GameState {
    let mut runner = GameRunner::from_state(state);
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        runner.act(GameAction::PassPriority).expect("pass");
    }
    runner.state().clone()
}

fn aura(
    sc: &mut GameScenario,
    name: &str,
    text: &str,
    enchant: TypeFilter,
    mana_cost: ManaCost,
) -> ObjectId {
    sc.add_enchantment_to_hand_from_oracle(P0, name, text)
        .with_subtypes(vec!["Aura"])
        .with_keyword(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
            enchant,
        ))))
        .with_mana_cost(mana_cost)
        .id()
}

fn blastoderm(sc: &mut GameScenario) -> ObjectId {
    sc.add_creature_from_oracle(P0, "Blastoderm", 5, 5, BLASTODERM)
        .with_keyword(Keyword::Shroud)
        .id()
}

fn legion_leadership(sc: &mut GameScenario) -> ObjectId {
    instant(
        sc,
        "Legion Leadership",
        LEGION_LEADERSHIP,
        cost(1, &[ManaCostShard::RedWhite]),
    )
}

const AS_CREATURE: GameAction = GameAction::ChooseAlternativeCast {
    choice: AlternativeCastDecision::Normal,
};
const BESTOWED: GameAction = GameAction::ChooseAlternativeCast {
    choice: AlternativeCastDecision::Alternative,
};

/// The bestow prompt for Glyph Elemental.
fn glyph_prompt(mut sc: GameScenario) -> GameState {
    let glyph = sc
        .add_creature_to_hand_from_oracle(P0, "Glyph Elemental", 2, 2, GLYPH_ELEMENTAL)
        .with_mana_cost(cost(1, &[ManaCostShard::White]))
        .id();
    let state = sc.build().state().clone();
    let cast = cast_action(&state, glyph);
    after(&state, &[cast])
}

/// CR 702.103a. With no creature of its own to enchant, the card is a creature.
#[test]
fn glyph_elemental_is_a_creature_without_a_friendly_host() {
    for (row, life, opposing) in [
        (
            "low life",
            4,
            [("Llanowar Elves", 1, 1), ("Air Elemental", 5, 5)],
        ),
        (
            "two bears",
            20,
            [("Grizzly Bears", 2, 2), ("Grizzly Bears", 2, 2)],
        ),
    ] {
        let mut sc = land_board(ManaColor::White, 2);
        sc.with_life(P0, life);
        sc.add_land_to_hand(P0, "Plains");
        for (name, power, toughness) in opposing {
            sc.add_creature(P1, name, power, toughness);
        }
        assert_always(row, &glyph_prompt(sc), 10, &[AS_CREATURE], &[BESTOWED]);
    }
}

/// CR 702.18a. An own creature with shroud cannot be the host.
#[test]
fn glyph_elemental_is_a_creature_beside_an_own_shroud_creature() {
    let mut sc = land_board(ManaColor::White, 2);
    let own = blastoderm(&mut sc);
    sc.add_creature(P1, "Grizzly Bears", 2, 2);
    sc.add_creature(P1, "Centaur Courser", 3, 3);
    let state = glyph_prompt(sc);
    assert!(state.objects[&own].has_keyword(&Keyword::Shroud));
    assert_always("Blastoderm", &state, 10, &[AS_CREATURE], &[BESTOWED]);
}

/// Good play: a friendly host leaves the choice to search, and gets the Aura.
#[test]
fn glyph_elemental_is_still_bestowed_on_an_own_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let state = glyph_prompt(sc);
    assert_offered("Glyph Elemental", &state, &[AS_CREATURE, BESTOWED]);
    let [_, hard, very_hard] = count_picks(&state, 10, &[BESTOWED]);
    assert_eq!([hard, very_hard], [10, 10]);

    assert_always(
        "bestowed",
        &after(&state, &[BESTOWED]),
        10,
        &[object(own)],
        &[object(opposing)],
    );
}

/// The same choice when a granted warp makes it a three-way prompt.
#[test]
fn everflame_eidolon_is_not_bestowed_without_a_friendly_host() {
    let mut sc = land_board(ManaColor::Red, 4);
    sc.with_life(P0, 4);
    let tannuk = sc
        .add_creature_from_oracle(P0, "Tannuk, Steadfast Second", 3, 5, TANNUK)
        .as_legendary()
        .with_color(vec![ManaColor::Red])
        .id();
    let greaves = sc
        .add_artifact_from_oracle(P0, "Lightning Greaves", LIGHTNING_GREAVES)
        .with_subtypes(vec!["Equipment"])
        .id();
    sc.add_creature(P1, "Llanowar Elves", 1, 1);
    sc.add_creature(P1, "Air Elemental", 5, 5);
    let eidolon = sc
        .add_creature_to_hand_from_oracle(P0, "Everflame Eidolon", 1, 1, EVERFLAME_EIDOLON)
        .with_color(vec![ManaColor::Red])
        .with_mana_cost(cost(1, &[ManaCostShard::Red]))
        .id();
    let state = resolve_stack(after(sc.build().state(), &[activation(greaves, 0)]));
    assert!(state.objects[&tannuk].has_keyword(&Keyword::Shroud));

    let cast = cast_action(&state, eidolon);
    let state = after(&state, &[cast]);
    let WaitingFor::CastingVariantChoice { options, .. } = &state.waiting_for else {
        panic!("expected three ways to cast: {:?}", state.waiting_for);
    };
    let option = |variant| GameAction::ChooseCastingVariant {
        index: options
            .iter()
            .position(|option| option.variant == variant)
            .expect("the way to cast is offered"),
    };
    assert_always(
        "Everflame Eidolon",
        &state,
        10,
        &[option(CastingVariant::Normal)],
        &[option(CastingVariant::Warp), option(CastingVariant::Bestow)],
    );
}

/// CR 613.1b (issue #9881). Control Magic must take an opposing creature in
/// either seat, even when the AI's own creature has the strictly lower ObjectId,
/// and must not be cast when no opposing creature is targetable.
#[test]
fn control_magic_takes_opposing_creature_in_either_seat() {
    for caster in [P0, P1] {
        let mut sc = GameScenario::new_n_player(2, 42);
        sc.at_phase(Phase::PreCombatMain);
        for seat in [P0, P1] {
            sc.with_library_top(
                seat,
                &["Card A", "Card B", "Card C", "Card D", "Card E", "Card F"],
            );
        }
        // Add P0's creature first so P0 strictly owns the lower ObjectId.
        let p0_creature = sc.add_creature(P0, "Prideful Parent", 2, 2).id();
        let p1_creature = sc.add_creature(P1, "Angel of Vitality", 2, 2).id();
        assert!(
            p0_creature < p1_creature,
            "fixture invariant: P0's creature must have the lower ObjectId"
        );
        for _ in 0..4 {
            sc.add_basic_land(caster, ManaColor::Blue);
        }
        let control_magic = sc
            .add_enchantment_to_hand_from_oracle(caster, "Control Magic", CONTROL_MAGIC)
            .with_subtypes(vec!["Aura"])
            .with_keyword(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                TypeFilter::Creature,
            ))))
            .with_mana_cost(cost(2, &[ManaCostShard::Blue; 2]))
            .id();

        let mut state = sc.build().state().clone();
        state.active_player = caster;
        state.priority_player = caster;
        state.waiting_for = WaitingFor::Priority { player: caster };

        let (own, opposing) = if caster == P0 {
            (p0_creature, p1_creature)
        } else {
            (p1_creature, p0_creature)
        };
        let cast = cast_action(&state, control_magic);
        assert_always_for(
            &format!("Control Magic cast ({caster:?})"),
            &state,
            caster,
            10,
            std::slice::from_ref(&cast),
            &[GameAction::PassPriority],
        );
        assert_always_for(
            &format!("Control Magic target ({caster:?})"),
            &after(&state, &[cast]),
            caster,
            10,
            &[object(opposing)],
            &[object(own)],
        );
    }

    // With no opposing creature on board, VeryHard holds Control Magic instead
    // of wasting it on the AI's own creature (`score_pre_cast` applies the soft
    // `wasted_cast_penalty` rather than a temperature-immune reject).
    let mut sc = land_board(ManaColor::Blue, 4);
    sc.add_creature(P0, "Prideful Parent", 2, 2);
    let control_magic = aura(
        &mut sc,
        "Control Magic",
        CONTROL_MAGIC,
        TypeFilter::Creature,
        cost(2, &[ManaCostShard::Blue; 2]),
    );
    let state = sc.build().state().clone();
    let cast = cast_action(&state, control_magic);
    assert_offered(
        "Control Magic held",
        &state,
        &[GameAction::PassPriority, cast],
    );
    assert_eq!(
        count_picks(&state, 10, &[GameAction::PassPriority])[2],
        10,
        "VeryHard holds Control Magic when no opposing creature is on board"
    );
}

/// CR 613.1b. A gain-control Aura that also grants a buff and `CantBeBlocked`
/// (Become the Pilot) must still target an opposing creature in either seat.
#[test]
fn become_the_pilot_takes_opposing_creature_in_either_seat() {
    for caster in [P0, P1] {
        let mut sc = GameScenario::new_n_player(2, 42);
        sc.at_phase(Phase::PreCombatMain);
        for seat in [P0, P1] {
            sc.with_library_top(
                seat,
                &["Card A", "Card B", "Card C", "Card D", "Card E", "Card F"],
            );
        }
        let p0_creature = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let p1_creature = sc.add_creature(P1, "Centaur Courser", 3, 3).id();
        assert!(p0_creature < p1_creature);
        for _ in 0..5 {
            sc.add_basic_land(caster, ManaColor::Blue);
        }
        let pilot = sc
            .add_enchantment_to_hand_from_oracle(caster, "Become the Pilot", BECOME_THE_PILOT)
            .with_subtypes(vec!["Aura"])
            .with_keyword(Keyword::Enchant(TargetFilter::Typed(TypedFilter::new(
                TypeFilter::Creature,
            ))))
            .with_mana_cost(cost(3, &[ManaCostShard::Blue; 2]))
            .id();

        let mut state = sc.build().state().clone();
        state.active_player = caster;
        state.priority_player = caster;
        state.waiting_for = WaitingFor::Priority { player: caster };

        let (own, opposing) = if caster == P0 {
            (p0_creature, p1_creature)
        } else {
            (p1_creature, p0_creature)
        };
        let cast = cast_action(&state, pilot);
        assert_always_for(
            &format!("Become the Pilot cast ({caster:?})"),
            &state,
            caster,
            10,
            std::slice::from_ref(&cast),
            &[GameAction::PassPriority],
        );
        assert_always_for(
            &format!("Become the Pilot target ({caster:?})"),
            &after(&state, &[cast]),
            caster,
            10,
            &[object(opposing)],
            &[object(own)],
        );
    }
}

/// CR 613.1b. Taking control is a loss for the creature's controller.
#[test]
fn spirit_away_takes_the_opposing_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let opposing = sc.add_creature(P1, "Colossal Dreadmaw", 6, 6).id();
    let spirit_away = aura(
        &mut sc,
        "Spirit Away",
        SPIRIT_AWAY,
        TypeFilter::Creature,
        cost(5, &[ManaCostShard::Blue, ManaCostShard::Blue]),
    );
    let state = sc.build().state().clone();
    let cast = cast_action(&state, spirit_away);
    assert_always(
        "cast",
        &state,
        10,
        std::slice::from_ref(&cast),
        &[GameAction::PassPriority],
    );
    assert_always(
        "target",
        &after(&state, &[cast]),
        10,
        &[object(opposing)],
        &[object(own)],
    );
}

#[test]
fn a_bestowed_hypnotic_siren_takes_the_opposing_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let opposing = sc.add_creature(P1, "Colossal Dreadmaw", 6, 6).id();
    let siren = sc
        .add_creature_to_hand_from_oracle(P0, "Hypnotic Siren", 1, 1, HYPNOTIC_SIREN)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue]))
        .id();
    let state = sc.build().state().clone();
    let cast = cast_action(&state, siren);
    assert_always(
        "Hypnotic Siren",
        &after(&state, &[cast, BESTOWED]),
        10,
        &[object(opposing)],
        &[object(own)],
    );
}

/// A control Aura is worth casting for an opposing permanent of any type, and
/// takes that permanent rather than one of the AI's own.
#[test]
fn control_auras_take_an_opposing_permanent() {
    let annex = (
        "Annex",
        ANNEX,
        TypeFilter::Land,
        cost(2, &[ManaCostShard::Blue; 2]),
    );
    let confiscate = (
        "Confiscate",
        CONFISCATE,
        TypeFilter::Permanent,
        cost(4, &[ManaCostShard::Blue; 2]),
    );
    type AddOpposing = fn(&mut GameScenario);
    let rows: [(_, AddOpposing); 3] = [
        (annex.clone(), |_| {}),
        (annex, |sc| {
            sc.add_creature(P1, "Centaur Courser", 3, 3);
        }),
        (confiscate, |sc| {
            sc.add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
                .as_legendary()
                .with_mana_cost(cost(1, &[ManaCostShard::Blue; 2]));
        }),
    ];
    for ((name, text, enchant, mana_cost), add_opposing) in rows {
        let mut sc = land_board(ManaColor::Blue, mana_cost.mana_value() as usize);
        sc.add_creature(P0, "Grizzly Bears", 2, 2);
        for _ in 0..3 {
            sc.add_basic_land(P1, ManaColor::Green);
        }
        add_opposing(&mut sc);
        let card = aura(&mut sc, name, text, enchant, mana_cost);
        let state = sc.build().state().clone();
        let cast = cast_action(&state, card);
        assert_always(
            &format!("{name} cast"),
            &state,
            10,
            std::slice::from_ref(&cast),
            &[GameAction::PassPriority],
        );

        let state = after(&state, &[cast]);
        let (own, opposing): (Vec<_>, Vec<_>) = legal_actions(&state)
            .into_iter()
            .filter_map(|action| match action {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(id)),
                } => Some(id),
                _ => None,
            })
            .partition(|id| state.objects[id].controller == P0);
        assert!(!own.is_empty() && !opposing.is_empty());
        let targets = |ids: Vec<ObjectId>| ids.into_iter().map(object).collect::<Vec<_>>();
        assert_always(
            &format!("{name} target"),
            &state,
            10,
            &targets(opposing),
            &targets(own),
        );
    }
}

fn saheeli(sc: &mut GameScenario) -> ObjectId {
    sc.add_planeswalker_from_oracle(P0, "Saheeli, Sublime Artificer", "Saheeli", 5, SAHEELI)
        .as_legendary()
        .id()
}

fn kiora(sc: &mut GameScenario) -> ObjectId {
    sc.add_creature_from_oracle(P0, "Kiora, the Rising Tide", 3, 2, KIORA)
        .as_legendary()
        .with_mana_cost(cost(2, &[ManaCostShard::Blue]))
        .id()
}

fn seedshark(sc: &mut GameScenario) -> ObjectId {
    sc.add_creature_from_oracle(P0, "Chrome Host Seedshark", 2, 4, SEEDSHARK)
        .with_mana_cost(cost(2, &[ManaCostShard::Blue]))
        .id()
}

fn small_artifact(sc: &mut GameScenario, name: &str, power: i32, toughness: i32) -> ObjectId {
    sc.add_creature(P0, name, power, toughness)
        .as_artifact_creature()
        .id()
}

/// The board as built, with `tokens` made tokens.
fn state_with_tokens(sc: GameScenario, tokens: &[ObjectId]) -> GameState {
    let mut state = sc.build().state().clone();
    for id in tokens {
        state.objects.get_mut(id).unwrap().is_token = true;
    }
    state
}

/// CR 704.5j. A copy that ends this turn is worth less than the real card, on a
/// token or not. At Medium the token row went wrong only after seed 9 of 0 to 19.
#[test]
fn the_real_legend_outlives_saheelis_copy() {
    for (name, power, toughness, is_token, seeds) in
        [("Ornithopter", 0, 2, false, 10), ("Servo", 1, 1, true, 20)]
    {
        let mut sc = board(2);
        let source = saheeli(&mut sc);
        let real = kiora(&mut sc);
        seedshark(&mut sc);
        let recipient = small_artifact(&mut sc, name, power, toughness);
        let tokens: &[ObjectId] = if is_token { &[recipient] } else { &[] };
        let state = resolve_stack(after(
            &state_with_tokens(sc, tokens),
            &[activation(source, 0), object(recipient), object(real)],
        ));
        assert_eq!(state.objects[&recipient].name, "Kiora, the Rising Tide");
        assert_always(
            name,
            &state,
            seeds,
            &[GameAction::ChooseLegend { keep: real }],
            &[GameAction::ChooseLegend { keep: recipient }],
        );
    }
}

/// CR 306.5c. Two of one planeswalker differ in loyalty.
#[test]
fn the_legend_rule_keeps_the_higher_loyalty() {
    for old_loyalty in [7, 1] {
        let mut sc = land_board(ManaColor::Blue, 3);
        let mana_cost = cost(1, &[ManaCostShard::Blue; 2]);
        let old = sc
            .add_planeswalker_from_oracle(P0, "Jace Beleren", "Jace", old_loyalty, JACE_BELEREN)
            .as_legendary()
            .with_mana_cost(mana_cost.clone())
            .id();
        let fresh = sc
            .add_creature_to_hand_from_oracle(P0, "Jace Beleren", 0, 0, JACE_BELEREN)
            .as_planeswalker_with_loyalty("Jace", 3)
            .as_legendary()
            .with_mana_cost(mana_cost)
            .id();
        let state = sc.build().state().clone();
        let cast = cast_action(&state, fresh);
        let state = resolve_stack(after(&state, &[cast]));
        let (best, worst) = if old_loyalty > 3 {
            (old, fresh)
        } else {
            (fresh, old)
        };
        assert_always(
            &format!("loyalty {old_loyalty} against 3"),
            &state,
            20,
            &[GameAction::ChooseLegend { keep: best }],
            &[GameAction::ChooseLegend { keep: worst }],
        );
    }
}

/// CR 704.5j. Copying a legend only trades it for a temporary one.
#[test]
fn saheeli_copies_the_nonlegendary_creature() {
    let mut sc = board(2);
    let source = saheeli(&mut sc);
    let legend = kiora(&mut sc);
    let shark = seedshark(&mut sc);
    let recipient = small_artifact(&mut sc, "Servo", 1, 1);
    let state = after(
        &state_with_tokens(sc, &[recipient]),
        &[activation(source, 0)],
    );
    assert_always("recipient", &state, 10, &[object(recipient)], &[]);
    assert_always(
        "source",
        &after(&state, &[object(recipient)]),
        10,
        &[object(shark)],
        &[object(legend)],
    );
}

#[test]
fn saheeli_does_not_copy_her_only_legend() {
    let mut sc = board(2);
    let source = saheeli(&mut sc);
    kiora(&mut sc);
    let servo = small_artifact(&mut sc, "Servo", 1, 1);
    assert_always(
        "only Kiora to copy",
        &state_with_tokens(sc, &[servo]),
        10,
        &[GameAction::PassPriority],
        &[activation(source, 0)],
    );
}

/// Good play: a small artifact becomes the 6/6.
#[test]
fn saheeli_copies_the_biggest_creature() {
    let mut sc = board(2);
    let source = saheeli(&mut sc);
    let legend = kiora(&mut sc);
    let dreadmaw = sc.add_creature(P0, "Colossal Dreadmaw", 6, 6).id();
    let ornithopter = small_artifact(&mut sc, "Ornithopter", 0, 2);
    let servo = small_artifact(&mut sc, "Servo", 1, 1);
    let state = state_with_tokens(sc, &[servo]);
    let activate = activation(source, 0);
    assert_always(
        "activation",
        &state,
        10,
        std::slice::from_ref(&activate),
        &[GameAction::PassPriority],
    );
    assert_always(
        "source",
        &after(&state, &[activate, object(servo)]),
        10,
        &[object(dreadmaw)],
        &[object(legend), object(ornithopter)],
    );
}

/// Turning one Servo into another buys nothing. The counts are what the AI did
/// before a copy was priced against its recipient; fewer is better.
#[test]
fn saheeli_swaps_equal_servos_no_more_often_than_before() {
    let mut sc = land_board(ManaColor::Blue, 0);
    let source = saheeli(&mut sc);
    let servos = [(); 2].map(|()| small_artifact(&mut sc, "Servo", 1, 1));
    let state = state_with_tokens(sc, &servos);
    let activate = [activation(source, 0)];
    assert_offered("two Servos", &state, &activate);
    let activations = count_picks(&state, 20, &activate);
    assert!(
        activations
            .iter()
            .zip([8, 6, 19])
            .all(|(&count, ceiling)| count <= ceiling),
        "activations of 20 at Medium, Hard and VeryHard: {activations:?}"
    );
}

#[test]
fn saheeli_turns_a_servo_into_the_bears() {
    let mut sc = land_board(ManaColor::Blue, 0);
    let source = saheeli(&mut sc);
    let servos = [(); 2].map(|()| small_artifact(&mut sc, "Servo", 1, 1));
    let bears = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    sc.add_creature(P1, "Centaur Courser", 3, 3);
    let state = after(
        &state_with_tokens(sc, &servos),
        &[activation(source, 0), object(servos[0])],
    );
    assert_always("source", &state, 10, &[object(bears)], &[object(servos[1])]);
}

/// CR 702.18a. The AI's own creature cannot be the target, so the spell can only
/// help an opponent. The second board has no creature of the AI's at all.
#[test]
fn legion_leadership_is_held_without_a_friendly_target() {
    for own_shroud in [true, false] {
        let mut sc = land_board(ManaColor::Red, 3);
        let own = own_shroud.then(|| blastoderm(&mut sc));
        sc.add_creature(P1, "Grizzly Bears", 2, 2);
        sc.add_creature(P1, "Centaur Courser", 3, 3);
        let legion = legion_leadership(&mut sc);
        let state = sc.build().state().clone();
        if let Some(own) = own {
            assert!(state.objects[&own].has_keyword(&Keyword::Shroud));
        }
        let cast = cast_action(&state, legion);
        assert_always(
            &format!("own shroud creature: {own_shroud}"),
            &state,
            10,
            &[GameAction::PassPriority],
            &[cast],
        );
    }
}

/// Good play: an own creature it may target gets the bonus.
#[test]
fn legion_leadership_is_cast_on_an_own_creature() {
    let mut sc = board(2);
    let own = sc.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let opposing = sc.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let legion = legion_leadership(&mut sc);
    let state = sc.build().state().clone();
    let cast = cast_action(&state, legion);
    assert_always(
        "cast",
        &state,
        10,
        std::slice::from_ref(&cast),
        &[GameAction::PassPriority],
    );
    assert_always(
        "target",
        &after(&state, &[cast]),
        10,
        &[object(own)],
        &[object(opposing)],
    );
}

/// Good play: the creature card may come from the opponent's graveyard, so the
/// spell needs no friendly target.
#[test]
fn rise_from_the_grave_is_cast_for_an_opposing_creature_card() {
    let mut sc = land_board(ManaColor::Black, 5);
    sc.add_creature(P0, "Grizzly Bears", 2, 2);
    sc.add_creature_to_graveyard(P1, "Colossal Dreadmaw", 6, 6);
    let rise = sorcery(
        &mut sc,
        "Rise from the Grave",
        RISE_FROM_THE_GRAVE,
        cost(4, &[ManaCostShard::Black]),
    );
    let state = sc.build().state().clone();
    let cast = cast_action(&state, rise);
    assert_always(
        "Rise from the Grave",
        &state,
        10,
        &[cast],
        &[GameAction::PassPriority],
    );
}

fn unctus(sc: &mut GameScenario) -> ObjectId {
    sc.add_creature_from_oracle(P0, "Unctus, Grand Metatect", 2, 4, UNCTUS)
        .as_legendary()
        .as_artifact_creature()
        .with_color(vec![ManaColor::Blue])
        .with_mana_cost(cost(1, &[ManaCostShard::Blue; 2]))
        .id()
}

/// CR 105.3 + CR 205.1b. Unctus is a blue artifact already; the Bears are not.
/// How often to pay for the bonus is left open, so that row only keeps it possible.
#[test]
fn unctus_improves_another_creature_and_not_himself() {
    let mut sc = land_board(ManaColor::Blue, 2);
    let source = unctus(&mut sc);
    let bears = sc
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_color(vec![ManaColor::Green])
        .id();
    let state = sc.build().state().clone();
    let activate = activation(source, 0);
    let activations = count_picks(&state, 10, std::slice::from_ref(&activate));
    assert!(
        activations.iter().all(|&count| count > 0),
        "activations of 10 at Medium, Hard and VeryHard: {activations:?}"
    );
    assert_always(
        "target",
        &after(&state, &[activate]),
        10,
        &[object(bears)],
        &[object(source)],
    );
}

/// Every creature is a blue artifact already, so the activation buys nothing.
#[test]
fn unctus_is_not_activated_when_nothing_would_change() {
    for (row, lands, with_sculptor) in [
        ("alone, paying life", 0, false),
        ("alone", 2, false),
        ("beside Etherium Sculptor", 2, true),
    ] {
        let mut sc = land_board(ManaColor::Blue, lands);
        let source = unctus(&mut sc);
        if with_sculptor {
            sc.add_creature_from_oracle(
                P0,
                "Etherium Sculptor",
                1,
                2,
                "Artifact spells you cast cost {1} less to cast.",
            )
            .as_artifact_creature()
            .with_color(vec![ManaColor::Blue])
            .with_mana_cost(cost(1, &[ManaCostShard::Blue]));
        }
        assert_always(
            row,
            sc.build().state(),
            10,
            &[GameAction::PassPriority],
            &[activation(source, 0)],
        );
    }
}

/// The untargeted form: a Vehicle that is a creature is not animated again.
#[test]
fn tangle_tumbler_is_not_animated_twice() {
    let mut sc = land_board(ManaColor::Green, 0);
    let vehicle = sc
        .add_artifact_from_oracle(P0, "Tangle Tumbler", TANGLE_TUMBLER)
        .with_subtypes(vec!["Vehicle"])
        .id();
    let clues = [(); 5].map(|()| sc.add_artifact_from_oracle(P0, "Clue", "").id());
    sc.add_creature(P1, "Centaur Courser", 3, 3);
    let state = state_with_tokens(sc, &clues);
    let animate = activation(vehicle, 1);
    let first = count_picks(&state, 10, std::slice::from_ref(&animate));
    assert!(
        first.iter().all(|&count| count > 0),
        "first animations of 10 at Medium, Hard and VeryHard: {first:?}"
    );

    let mut runner = GameRunner::from_state(state);
    runner.act(animate.clone()).expect("the first animation");
    while !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        let payment = legal_actions(runner.state())
            .into_iter()
            .find(|action| !matches!(action, GameAction::CancelCast))
            .expect("tokens to tap");
        runner.act(payment).expect("tap the tokens");
    }
    let state = resolve_stack(runner.state().clone());
    assert!(state.objects[&vehicle]
        .card_types
        .core_types
        .contains(&CoreType::Creature));
    assert_always(
        "second animation",
        &state,
        10,
        &[GameAction::PassPriority],
        &[animate],
    );
}
