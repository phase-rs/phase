//! Who the AI points a multi-part effect at: the target slot is read for what
//! each instruction does to the object or player that fills it (CR 608.2c).
//!
//! Every row reaches its prompt through a real cast, activation or trigger and
//! first checks that the engine offers both the good and the bad target. Hard
//! and VeryHard take the top-ranked candidate, so they must agree on every seed;
//! Medium samples by design, so there the ranking is asserted. Search runs in
//! measurement mode, which has no wall-clock limit.
//!
//! Oracle text verbatim from MTGJSON.

use engine::ai_support::{legal_actions, AiDecisionContract};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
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
    let looks: [(
        fn(&mut GameScenario, &str, &str, ManaCost) -> ObjectId,
        _,
        _,
    ); 2] = [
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
