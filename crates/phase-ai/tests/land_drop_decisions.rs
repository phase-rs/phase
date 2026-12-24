use engine::ai_support::candidate_actions;
use engine::database::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use phase_ai::search::{choose_action, score_candidates};
use rand::{rngs::SmallRng, SeedableRng};

use engine::types::{
    game_state::{GameState, WaitingFor},
    identifiers::ObjectId,
};
use std::sync::OnceLock;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Label {
    Fix,
    Control,
    NotRanked,
}
use Label::*;
struct Row {
    name: &'static str,
    board: &'static [&'static str],
    lands: &'static [&'static str],
    spells: &'static [&'static str],
    label: Label,
    best: &'static [&'static str],
}
impl Row {
    fn seats(&self) -> u8 {
        if matches!(
            self.name,
            "kraken"
                | "cathedral"
                | "cathedral_control"
                | "bell"
                | "bell_control"
                | "living"
                | "living_control"
                | "crasher"
                | "crasher_control"
                | "raceway"
                | "raceway_control"
                | "lava"
                | "bolt"
                | "bolt_shortcut"
                | "ginger"
                | "ginger_control"
                | "ape"
                | "ape_control"
                | "armor"
                | "armor_control"
        ) {
            2
        } else {
            4
        }
    }
}

// This table is also compiled on the base checkout. Keep it independent of
// the forecast API and of private sweep state.
macro_rules! rows {
    ($( $test:ident: $board:expr, $lands:expr, $spells:expr, $label:ident, $best:expr; )*) => {
        const ROWS: &[Row] = &[$(Row {
            name: stringify!($test),
            board: $board,
            lands: $lands,
            spells: $spells,
            label: $label, best: $best,
        }),*];

        $(
            #[test]
            fn $test() {
                run(ROWS.iter().find(|r| r.name == stringify!($test)).unwrap(), false);
            }
        )*

        #[test]
        #[ignore = "Markdown for the paired decision report"]
        fn report_land_decisions() {
            println!("| Position | Hand | Seed | Issued | Scores descending | Choice | First applied land and outcome | Label | Land / non-land / inferior | Judged better land |\n|---|---|---|---|---|---|---|---|---|---|");
            for row in ROWS {
                run(row, true);
            }
        }
    }
}

rows! {
    r1: &["Swamp"], &["Spire Garden", "Rain-Slicked Copse"], &["Cultivate"], NotRanked, &[];
    r1b: &["Swamp"], &["Spire Garden", "Rain-Slicked Copse"], &["Cultivate", "Night's Whisper"], Fix, &["Spire Garden"];
    r2: &[], &["Island", "Temple of Enlightenment"], &["Gossip's Talent"], NotRanked, &[];
    r2b: &[], &["Island", "Temple of Enlightenment"], &["Gossip's Talent", "Ponder"], NotRanked, &[];
    r3: &["Mountain"], &["Forest", "Restless Ridgeline"], &["Cultivate"], Fix, &["Restless Ridgeline"];
    r3b: &["Mountain", "Forest"], &["Forest", "Restless Ridgeline"], &["Cultivate"], Fix, &["Forest"];
    r4: &[], &["Island", "Island", "Radiant Summit"], &["Arcane Signet"], Fix, &["Radiant Summit"];
    r5: &[], &["Island", "Oran-Rief, the Vastwood"], &["Rampant Growth"], Fix, &["Oran-Rief, the Vastwood"];
    r5b: &[], &["Island", "Oran-Rief, the Vastwood"], &["Rampant Growth", "Ponder"], Fix, &["Island"];
    r6: &[], &["Forest", "Mosswort Bridge"], &["Cultivate"], NotRanked, &[];
    r6b: &[], &["Forest", "Mosswort Bridge"], &["Cultivate", "Llanowar Elves"], NotRanked, &[];
    r7: &["Swamp"], &["Command Beacon", "Clifftop Retreat"], &["Cultivate"], NotRanked, &[];
    r7b: &["Swamp"], &["Command Beacon", "Clifftop Retreat"], &["Cultivate", "Arcane Signet"], Control, &["Command Beacon"];
    r8: &[], &["Animal Sanctuary", "Temple of Plenty"], &["Farseek"], NotRanked, &[];
    r8b: &[], &["Animal Sanctuary", "Temple of Plenty"], &["Farseek", "Sol Ring"], NotRanked, &[];
    r9: &["Forest"], &["Exotic Orchard", "Tranquil Cove"], &["Gilraen, Dúnedain Protector"], NotRanked, &[];
    r9b: &["Forest"], &["Exotic Orchard", "Tranquil Cove"], &["Gilraen, Dúnedain Protector", "Rampant Growth"], NotRanked, &[];
    r10: &["Plains"], &["Plains", "Barren Moor"], &["Teyo, the Shieldmage"], Fix, &["Barren Moor"];
    r10b: &["Plains"], &["Plains", "Barren Moor"], &["Teyo, the Shieldmage", "Adanto Vanguard"], Control, &["Plains"];
    r11: &["Plains"], &["Mountain", "Thriving Bluff"], &["Cut a Deal"], Fix, &["Thriving Bluff"];
    r11b: &["Plains"], &["Mountain", "Thriving Bluff"], &["Cut a Deal", "Adanto Vanguard"], Control, &["Mountain"];
    r12: &["Forest", "Forest", "Forest", "Karplusan Forest"], &["Terramorphic Expanse", "Forest"], &["Unnatural Growth"], NotRanked, &[];
    r13: &["Swamp", "Forest", "Island"], &["Thriving Grove", "Undergrowth Stadium"], &["Corpsejack Menace"], Control, &["Undergrowth Stadium"];
    r14: &["Swamp", "Swamp", "Forest", "Forest", "Forest"], &["Evolving Wilds", "Swamp"], &["Massacre Wurm"], NotRanked, &[];
    r15: &["Plains"], &["Plains", "Prairie Stream"], &["Aethergeode Miner"], Control, &["Plains"];
    r16: &["Island"], &["Academy Ruins", "Forest"], &["Growth Spiral"], NotRanked, &[];
    r18: &["Island", "Mountain"], &["Swamp", "Forest"], &["Animar, Soul of Elements"], Control, &["Forest"];
    r20: &["Island", "Luxury Suite"], &["Island", "Smoldering Marsh"], &["Iron Monger, Sadistic Tycoon"], Control, &["Island"];
    r20b: &["Island", "Luxury Suite"], &["Island", "Smoldering Marsh"], &[], Fix, &["Island"];
    r21: &["Forest", "Plains"], &["Evolving Wilds", "Forest"], &["M'Baku, Jabari Chieftain"], NotRanked, &[];
    r22: &["Forest", "Forest", "Island"], &["Zanarkand, Ancient Metropolis", "Temple of Enlightenment"], &["Adanto Vanguard"], NotRanked, &[];
    r23: &["Plains", "Plains", "Island"], &["Seachrome Coast", "Cascade Bluffs"], &["Skyclave Apparition"], Control, &["Cascade Bluffs"];
    r23b: &["Plains", "Plains", "Island"], &["Seachrome Coast", "Cascade Bluffs"], &["Skyclave Apparition"], NotRanked, &[];
    r24: &["Mountain", "Mountain"], &["Treasure Vault", "Foreboding Ruins", "Swamp"], &["Read the Bones"], NotRanked, &[];
    r25: &["Mountain", "Mountain", "Mountain"], &["Swamp", "Foreboding Ruins"], &["Goldspan Dragon"], Fix, &["Foreboding Ruins"];
    r26: &["Swamp", "Mountain"], &["Mountain", "Foreboding Ruins"], &["Bedevil"], NotRanked, &[];
    r26b: &["Swamp", "Mountain"], &["Mountain", "Foreboding Ruins"], &["Bedevil"], NotRanked, &[];
    r27: &["Plains", "Plains"], &["Castle Vantress", "Sea of Clouds"], &["Mindwhisker"], Control, &["Sea of Clouds"];
    r28: &["Plains", "Forest"], &["Plains", "Razorverge Thicket"], &["Massacre Wurm"], Fix, &["Razorverge Thicket"];
    s17: &["Blood Crypt"], &["Strip Mine", "Llanowar Wastes"], &["Rampant Growth"], NotRanked, &[];
    g1: &[], &["Gateway Plaza", "Temple of Enlightenment"], &[], NotRanked, &[];
    r4b: &["Island";2], &["Island","Island","Radiant Summit"], &["Arcane Signet"], NotRanked, &[];
    r12b: &["Forest","Forest","Forest","Karplusan Forest"], &["Terramorphic Expanse","Forest"], &[], NotRanked, &[];
    r13b: &["Swamp","Forest","Island"], &["Thriving Grove","Undergrowth Stadium"], &["Corpsejack Menace"], Control, &[];
    r14b: &["Swamp","Forest","Forest","Forest"], &["Evolving Wilds","Swamp"], &["Massacre Wurm"], NotRanked, &[];
    r15b: &["Plains";2], &["Plains","Prairie Stream"], &["Aethergeode Miner"], NotRanked, &[];
    r16b: &["Island","Forest"], &["Academy Ruins","Forest"], &["Growth Spiral"], NotRanked, &[];
    r18b: &["Island","Mountain"], &["Swamp","Forest"], &[], Control, &[];
    r21b: &["Forest","Plains"], &["Evolving Wilds","Forest"], &[], NotRanked, &[];
    r22b: &["Forest","Forest","Island"], &["Zanarkand, Ancient Metropolis","Temple of Enlightenment"], &["Llanowar Elves"], NotRanked, &[];
    r24b: &["Mountain";2], &["Treasure Vault","Foreboding Ruins","Swamp","Mountain"], &["Read the Bones"], NotRanked, &[];
    r25b: &["Mountain";3], &["Swamp","Foreboding Ruins","Mountain"], &["Goldspan Dragon"], Control, &[];
    r27b: &["Plains";2], &["Castle Vantress","Sea of Clouds"], &["Mindwhisker"], Control, &[];
    r28b: &["Plains"], &["Plains","Razorverge Thicket"], &["Massacre Wurm"], Control, &[];
    counterspell: &["Island"], &["Island","Dimir Guildgate"], &["Counterspell"], NotRanked, &[];
    pact: &["Island"], &["Island","Dimir Guildgate"], &["Pact of Negation"], NotRanked, &[];
    flash: &["Island"], &["Island","Dimir Guildgate"], &["Ambush Viper"], NotRanked, &[];
    divination: &["Island"], &["Island","Dimir Guildgate"], &["Divination"], Fix, &["Dimir Guildgate"];
    upkeep: &[], &["Halls of Mist","Island"], &[], NotRanked, &[];
    targetless: &[], &["Mountain","Teetering Peaks"], &[], NotRanked, &[];
    targetless_control: &[], &["Mountain","Oran-Rief, the Vastwood"], &[], Fix, &["Oran-Rief, the Vastwood"];
    suppressed: &[], &["Island","Simic Growth Chamber"], &[], NotRanked, &[];
    suppressed_control: &[], &["Island","Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    tied: &[], &["Tropical Island", "Forest", "Island"], &["Llanowar Elves", "Ancestral Vision"], NotRanked, &[];
    tied_control: &[], &["Tropical Island", "Tropical Island", "Island"], &["Llanowar Elves", "Ancestral Vision"], NotRanked, &[];
    exploration: &["Forest", "Exploration"], &["Forest", "Forest", "Simic Guildgate"], &["Cultivate"], NotRanked, &[];
    exploration_last: &["Forest", "Exploration"], &["Forest", "Simic Guildgate"], &[], Fix, &["Simic Guildgate"];
    cathedral: &["Swamp", "Mountain", "Grizzly Bears"], &["Cathedral of War", "Blackcleave Cliffs"], &[], NotRanked, &[];
    cathedral_control: &["Swamp", "Mountain", "Grizzly Bears"], &["Restless Ridgeline", "Blackcleave Cliffs"], &[], Fix, &["Blackcleave Cliffs"];
    arch: &["Island"; 9], &["Arch of Orazca", "Dimir Guildgate"], &[], NotRanked, &[];
    arch_control: &["Island"; 8], &["Arch of Orazca", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    delver: &[], &["Forest", "Simic Guildgate"], &["Delver of Secrets"], NotRanked, &[];
    delver_control: &[], &["Forest", "Simic Guildgate"], &["Air Elemental"], Fix, &["Simic Guildgate"];
    bell: &["Kormus Bell", "Mass Hysteria"], &["Swamp", "Dimir Guildgate"], &[], NotRanked, &[];
    bell_control: &["Mass Hysteria"], &["Swamp", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    living: &["Island", "Island", "Living Lands"], &["Forest", "Dimir Guildgate"], &[], NotRanked, &[];
    living_control: &["Island", "Island"], &["Forest", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    crasher: &["Island", "Island", "Island", "Island", "Island", "Island", "Glacial Crasher"], &["Mountain", "Dimir Guildgate"], &[], NotRanked, &[];
    crasher_control: &["Island", "Island", "Island", "Island", "Island", "Island", "Grizzly Bears"], &["Mountain", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    raceway: &["Mountain", "Mountain", "Grizzly Bears"], &["Amonkhet Raceway", "Dimir Guildgate"], &[], NotRanked, &[];
    raceway_control: &["Mountain", "Mountain", "Grizzly Bears"], &["Mountain", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    ape: &["Mountain", "Kird Ape"], &["Forest", "Dimir Guildgate"], &[], NotRanked, &[];
    ape_control: &["Mountain", "Grizzly Bears"], &["Forest", "Dimir Guildgate"], &[], Fix, &["Dimir Guildgate"];
    tower: &["Island"; 2], &["Reliquary Tower", "Dimir Guildgate"], &["Air Elemental"; 7], NotRanked, &[];
    tower_control: &["Island"; 2], &["Island", "Dimir Guildgate"], &["Air Elemental"; 7], Fix, &["Dimir Guildgate"];
    rift_win: &["Forest"; 2], &["Blackcleave Cliffs", "Island"], &["Rift Bolt"], Fix, &["Blackcleave Cliffs"];
    ginger: &["Forest", "Forest"], &["Ancient Tomb", "Seachrome Coast", "Forest"], &["Gingerbrute", "Gingerbrute"], NotRanked, &[];
    ginger_control: &["Forest", "Forest"], &["Ancient Tomb", "Seachrome Coast", "Forest"], &[], Fix, &["Seachrome Coast"];
    kicker: &["Mountain", "Mountain"], &["Ancient Tomb", "Blackcleave Cliffs"], &["Goblin Ruinblaster"], NotRanked, &[];
    kicker_control: &["Mountain", "Mountain"], &["Ancient Tomb", "Rakdos Guildgate"], &["Goblin Ruinblaster"], Fix, &["Ancient Tomb"];
    hussar: &["Island", "Island"], &["Plains", "Darkslick Shores"], &["Court Hussar"], NotRanked, &[];
    hussar_control: &["Island", "Island"], &["Plains", "Dimir Guildgate"], &["Court Hussar"], Control, &["Plains"];
    rift_tie: &["Mountain", "Mountain"], &["Mountain", "Island"], &["Rift Bolt", "Divination"], NotRanked, &[];
    rift_tie_control: &["Mountain", "Mountain"], &["Mountain", "Island"], &["Divination"], Control, &[];
    shock_red: &["Swamp"], &["Blood Crypt", "Plains"], &["Lava Spike"], NotRanked, &[];
    shock_red_control: &["Swamp"], &["Blackcleave Cliffs", "Plains"], &["Lava Spike"], Fix, &["Blackcleave Cliffs"];
    exploration_control: &["Forest"], &["Forest", "Forest", "Simic Guildgate"], &["Cultivate"], Fix, &["Simic Guildgate"];
    suspend_untapped: &[], &["Island", "Mountain", "Clifftop Retreat"], &["Ancestral Vision"], NotRanked, &[];
    suspend_untapped_control: &[], &["Island", "Mountain", "Clifftop Retreat"], &["Tidings"], Fix, &["Mountain"];
    rift: &["Forest", "Forest"], &["Mountain", "Seachrome Coast"], &["Rift Bolt"], NotRanked, &[];
    rift_control: &["Forest", "Forest"], &["Mountain", "Seachrome Coast"], &[], Fix, &["Seachrome Coast"];
    rock_divination: &["Swamp"], &["Island", "Mountain", "Clifftop Retreat"], &["Sol Ring", "Divination"], NotRanked, &[];
    rock_divination_control: &["Swamp"], &["Island", "Mountain", "Clifftop Retreat"], &["Divination"], Fix, &["Mountain"];
    cycling_untapped: &[], &["Island", "Mountain", "Clifftop Retreat"], &["Striped Riverwinder"], NotRanked, &[];
    cycling_untapped_control: &[], &["Island", "Mountain", "Clifftop Retreat"], &["Divination"], Fix, &["Mountain"];
    own_ability: &[], &["Island", "Evolving Wilds"], &["Ponder"], NotRanked, &[];
    own_ability_control: &[], &["Island", "Forest"], &["Ponder"], Fix, &["Island"];
    two_castable: &["Forest", "Forest"], &["Forest", "Island"], &["Rampant Growth", "Divination"], NotRanked, &[];
    two_castable_control: &["Forest", "Forest"], &["Forest", "Island"], &["Divination"], Fix, &["Island"];
    x_cost: &["Forest";2], &["Forest","Oran-Rief, the Vastwood"], &["Stonecoil Serpent"], NotRanked, &[];
    foretell: &["Island"], &["Island","Dimir Guildgate"], &["Augury Raven"], NotRanked, &[];
    plot: &["Mountain"], &["Mountain","Dimir Guildgate"], &["Slickshot Show-Off"], Control, &["Mountain"];
    bolt: &["Island"], &["Mountain","Forest"], &["Lightning Bolt","Rampant Growth"], NotRanked, &[];
    shock: &["Swamp"], &["Blood Crypt","Plains"], &["Duress"], NotRanked, &[];
    third_turn: &[], &["Starting Town","Mistvault Bridge"], &[], NotRanked, &[];
    prairie: &["Plains"], &["Prairie Stream","Island"], &[], Fix, &["Island"];
    bridge: &[], &["Mistvault Bridge","Island"], &[], Fix, &["Mistvault Bridge"];
    phase_trigger: &[], &["Glimmervoid","Oran-Rief, the Vastwood"], &["Llanowar Elves"], NotRanked, &[];
    damaged: &["Maro"], &["Island","Forest","Swamp"], &[], NotRanked, &[];
    undamaged: &["Maro"], &["Island","Forest","Swamp"], &[], NotRanked, &[];
    undamaged_control: &["Grizzly Bears"], &["Island","Forest","Swamp"], &[], Control, &[];
    gateway: &[], &["Forest","Gateway Plaza"], &[], NotRanked, &[];
    bounce: &[], &["Forest","Simic Growth Chamber"], &[], NotRanked, &[];
    lotus: &[], &["Forest","Lotus Field"], &[], NotRanked, &[];
    ankh: &["Ankh of Mishra"], &["Forest","Dimir Guildgate"], &[], NotRanked, &[];
    five: &[], &["Forest";5], &[], NotRanked, &[];
    lava: &["Island"], &["Mountain","Forest"], &["Lava Spike","Rampant Growth"], NotRanked, &[];
    cobra: &["Forest";2], &["Forest","Oran-Rief, the Vastwood"], &["Lotus Cobra"], NotRanked, &[];
    titan: &["Forest", "Forest", "Forest", "Forest"], &["Forest", "Simic Guildgate"], &["Kavu Titan"], NotRanked, &[];
    titan_control: &["Forest", "Forest", "Forest", "Forest"], &["Forest", "Simic Guildgate"], &["Platinum Angel"], Fix, &["Simic Guildgate"];
    roost: &["Island", "Island", "Island"], &["Island", "Dimir Guildgate"], &["Roost of Drakes"], NotRanked, &[];
    roost_control: &["Island", "Island", "Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    rock: &["Forest"], &["Forest", "Simic Guildgate"], &["Sol Ring", "Cultivate"], NotRanked, &[];
    rock_control: &["Forest"], &["Forest", "Simic Guildgate"], &["Platinum Angel", "Cultivate"], Fix, &["Simic Guildgate"];
    cantrip: &["Island", "Island"], &["Island", "Dimir Guildgate"], &["Ponder"], NotRanked, &[];
    cantrip_control: &["Island", "Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    horn: &["Plains", "Plains", "Plains"], &["Plains", "Azorius Guildgate"], &["Horn of Valhalla"], NotRanked, &[];
    horn_control: &["Plains", "Plains", "Plains"], &["Plains", "Azorius Guildgate"], &["Platinum Angel"], Fix, &["Azorius Guildgate"];
    sprite: &["Island", "Island"], &["Island", "Dimir Guildgate"], &["Hypnotic Sprite"], NotRanked, &[];
    sprite_control: &["Island", "Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    granted: &["Island", "Teferi, Mage of Zhalfir"], &["Island", "Dimir Guildgate"], &["Air Elemental"], NotRanked, &[];
    granted_control: &["Island", "Teferi, Mage of Zhalfir"], &["Island", "Dimir Guildgate"], &["Tidings"], Fix, &["Dimir Guildgate"];
    companion: &["Island", "Island"], &["Island", "Dimir Guildgate"], &[], NotRanked, &[];
    companion_control: &["Island", "Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    suspend: &[], &["Island", "Dimir Guildgate"], &["Ancestral Vision"], NotRanked, &[];
    suspend_control: &[], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    evoke: &["Island", "Island", "Island", "Island"], &["Island", "Dimir Guildgate"], &["Mulldrifter"], NotRanked, &[];
    evoke_control: &["Island", "Island", "Island", "Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    tome: &["Island", "Island", "Island", "Jayemdae Tome"], &["Island", "Dimir Guildgate"], &[], NotRanked, &[];
    tome_control: &["Island", "Island", "Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    plot_only: &["Forest"], &["Forest", "Simic Guildgate"], &["Beastbond Outcaster"], NotRanked, &[];
    plot_only_control: &["Forest"], &["Forest", "Simic Guildgate"], &["Platinum Angel"], Fix, &["Simic Guildgate"];
    foretell_control: &["Island"], &["Island", "Dimir Guildgate"], &["Platinum Angel"], Fix, &["Dimir Guildgate"];
    foretell_short: &[], &["Island", "Dimir Guildgate"], &["Augury Raven"], Fix, &["Dimir Guildgate"];
    plot_short: &[], &["Forest", "Simic Guildgate"], &["Beastbond Outcaster"], Fix, &["Simic Guildgate"];
    slickshot_short: &[], &["Mountain", "Dimir Guildgate"], &["Slickshot Show-Off"], Fix, &["Dimir Guildgate"];
    bolt_shortcut: &["Mountain"], &["Forest","Oran-Rief, the Vastwood"], &["Lightning Bolt"], NotRanked, &[];
}

// CR 702.139a: carry the result of an eligible pregame reveal into the priority fixture.
fn declare_jegantha(state: &mut GameState, db: &engine::database::CardDatabase) {
    use engine::game::{
        companion::check_companion_reveal, deck_loading::DeckEntry, scenario::GameRunner,
    };
    use engine::types::game_state::{CompanionDeclaration, PlayerDeckPool};
    let entry =
        |name, count| DeckEntry::from_resolved_face(db, db.get_face_by_name(name).unwrap(), count);
    let mut pregame = GameState::new(state.format_config.clone(), 4, 42);
    pregame.deck_pools = vec![PlayerDeckPool {
        player: P0,
        current_main: vec![entry("Island", 59), entry("Dimir Guildgate", 1)].into(),
        current_sideboard: vec![entry("Jegantha, the Wellspring", 1)].into(),
        ..Default::default()
    }];
    pregame.waiting_for = check_companion_reveal(&pregame, P0).unwrap();
    let WaitingFor::CompanionReveal {
        player: P0,
        eligible_companions,
    } = &pregame.waiting_for
    else {
        panic!("missing companion offer")
    };
    assert_eq!(eligible_companions.len(), 1);
    let choice = CompanionDeclaration::Reveal(eligible_companions[0].clone());
    let mut runner = GameRunner::from_state(pregame);
    runner.act(GameAction::DeclareCompanion { choice }).unwrap();
    state.players[0].companion = Some(runner.state().players[0].companion.clone().unwrap());
}

fn position(row: &Row, reverse: bool) -> (GameState, Vec<ObjectId>, Vec<ObjectId>) {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    let db = DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap());
    let seats = row.seats();
    let mut s = GameScenario::new_n_player(seats, 42);
    s.at_phase(Phase::PreCombatMain);
    for n in 0..seats {
        let p = PlayerId(n);
        s.with_life(
            p,
            match (n, row.name) {
                (1, "bell" | "bell_control") => 1,
                (1, "crasher" | "crasher_control") => 5,
                (1, "kraken") => 6,
                (1, "cathedral" | "cathedral_control") => 3,
                (0, "cathedral" | "cathedral_control") => 20,
                (
                    _,
                    "kraken" | "bell" | "bell_control" | "living" | "living_control" | "crasher"
                    | "crasher_control" | "raceway" | "raceway_control" | "armor" | "armor_control",
                ) => 20,
                (0, "ginger" | "ginger_control" | "ape" | "ape_control") => 20,
                (1, "ginger" | "ginger_control" | "ape" | "ape_control") => 2,
                (0, "r12" | "r12b") => 1,
                (
                    1,
                    "lava" | "bolt" | "bolt_shortcut" | "rift" | "rift_control" | "rift_tie"
                    | "rift_tie_control",
                ) => 3,
                _ => 40,
            },
        );
        for _ in 0..6 {
            s.add_real_card(p, "Wastes", Zone::Library, db);
        }
    }
    let mut board = vec![];
    for name in row.board {
        board.push(s.add_real_card(
            P0,
            name,
            if row.name == "s17" {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            },
            db,
        ));
    }
    match row.name {
        "kraken" | "armor_control" => {
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        }
        "r9" | "r9b" => {
            s.add_real_card(P1, "Mountain", Zone::Battlefield, db);
        }
        "suppressed" | "suppressed_control" => {
            s.add_real_card(P1, "Elesh Norn, Mother of Machines", Zone::Battlefield, db);
        }
        "r26" => {
            s.add_real_card(P1, "Llanowar Elves", Zone::Battlefield, db);
        }
        _ => {}
    }
    let mut hand = row
        .lands
        .iter()
        .chain(row.spells)
        .copied()
        .collect::<Vec<_>>();
    if reverse {
        hand.reverse();
    }
    let mut ids = hand
        .iter()
        .map(|n| s.add_real_card(P0, n, Zone::Hand, db))
        .collect::<Vec<_>>();
    if reverse {
        ids.reverse();
    }
    let spells = ids.split_off(row.lands.len());
    let armor = (row.name == "armor").then(|| {
        use engine::types::mana::{ManaType, ManaUnit};
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 3],
        );
        s.add_real_card(P0, "Blanchwood Armor", Zone::Hand, db)
    });
    let mut r = s.build();
    if let Some(armor) = armor {
        let creature = r.state().library_of(P1)[0];
        engine::game::morph::manifest(r.state_mut(), P1, &mut vec![]).unwrap();
        r.cast(armor).target_object(creature).resolve();
        let state = r.state();
        assert!(state.stack.is_empty());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(state.objects[&armor].zone, Zone::Battlefield);
        assert!(state.objects[&creature].attachments.contains(&armor));
    }
    if matches!(row.name, "damaged" | "undamaged") {
        engine::game::layers::evaluate_layers(r.state_mut());
    }
    if row.name == "companion" {
        declare_jegantha(r.state_mut(), db);
    }
    if row.name == "s17" {
        // Set up a pre-existing shock land without a new as-enters payment.
        engine::game::zones::move_to_zone(r.state_mut(), board[0], Zone::Battlefield, &mut vec![]);
    }
    match row.name {
        "r13b" | "r27b" => {
            r.state_mut().players[2].is_eliminated = true;
            r.state_mut().players[3].is_eliminated = true;
        }
        "exploration_last" => {
            r.state_mut().players[0].lands_played_this_turn = 1;
            r.state_mut().lands_played_this_turn = 1;
        }
        "third_turn" => r.state_mut().players[0].turns_taken = 3,
        "damaged" => r
            .state_mut()
            .objects
            .get_mut(&board[0])
            .unwrap()
            .set_damage_marked(2),
        _ => {}
    }
    for id in board {
        let o = r.state_mut().objects.get_mut(&id).unwrap();
        assert_eq!(o.zone, Zone::Battlefield);
        o.tapped = matches!(
            row.name,
            "arch"
                | "arch_control"
                | "rift_win"
                | "rift"
                | "rift_control"
                | "rift_tie"
                | "rift_tie_control"
                | "ginger"
                | "ginger_control"
        ) || row.name == "r23" && o.name == "Island";
    }
    (r.state().clone(), ids, spells)
}

fn land(a: &GameAction) -> Option<ObjectId> {
    match a {
        GameAction::PlayLand { object_id, .. } => Some(*object_id),
        _ => None,
    }
}
fn run(row: &Row, report: bool) {
    let seats = row.seats();
    let config =
        create_config_for_players(AiDifficulty::Hard, Platform::Native, seats).into_measurement(42);
    let mut results = Vec::new();
    for reverse in [false, true] {
        let (s, ids, spells) = position(row, reverse);
        let issued = candidate_actions(&s)
            .into_iter()
            .map(|c| c.action)
            .collect::<Vec<_>>();
        let mut actual = issued.iter().filter_map(land).collect::<Vec<_>>();
        let mut expected = ids.clone();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected, "{}", row.name);
        assert!(issued.contains(&GameAction::PassPriority));
        let cast = |a: &GameAction| matches!(a,GameAction::CastSpell{object_id,..} if spells.contains(object_id));
        if row.name == "cobra" {
            assert!(issued.iter().any(cast));
        }
        // Public scoring is deterministic under this fixed measurement config.
        let mut scores = score_candidates(&s, P0, &config);
        let ordinary = matches!(
            row.name,
            "bell" | "living" | "raceway" | "crasher" | "cathedral" | "arch" | "delver" | "armor"
        )
        .then(|| {
            let mut stable = scores.clone();
            stable.sort_by(|a, b| a.0.cmp_stable(&b.0));
            stable
        });
        scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut counts = [0usize; 3];
        let mut below_max = 0;
        let best_score = scores
            .iter()
            .find(|(a, _)| land(a).is_some())
            .map(|(_, v)| *v);
        let max_is_inferior = scores.iter().any(|(a, v)| {
            Some(*v) == best_score
                && land(a).is_some_and(|id| {
                    !row.best.is_empty() && !row.best.contains(&s.objects[&id].name.as_str())
                })
        });
        if !report {
            if row.name == "r24b" {
                assert!(issued.len() > 4);
                assert_eq!(scores.len(), 4, "{scores:?}");
            } else if issued.len() <= 4 && row.name != "bolt_shortcut" {
                assert!(
                    issued.iter().all(|a| scores.iter().any(|(b, _)| a == b)),
                    "{} {issued:?} {scores:?}",
                    row.name
                );
            }
        }
        for seed in 0..64 {
            let mut rng = SmallRng::seed_from_u64(seed);
            let choice = choose_action(&s, P0, &config, &mut rng).unwrap();
            if let Some(stable) = &ordinary {
                let expected = phase_ai::search::select_safe_action_from_scores(
                    &s,
                    stable,
                    config.temperature,
                    &mut SmallRng::seed_from_u64(seed),
                );
                assert_eq!(
                    Some(&choice),
                    expected.as_ref(),
                    "{} {reverse} {seed}",
                    row.name
                );
            }
            if row.name == "bolt_shortcut" {
                assert!(cast(&choice) && issued.contains(&choice), "{choice:?}");
            }
            let selected = land(&choice);
            let inferior = selected.is_some_and(|id| {
                !row.best.is_empty() && !row.best.contains(&s.objects[&id].name.as_str())
            });
            counts[usize::from(selected.is_none())] += 1;
            counts[2] += usize::from(inferior);
            if selected.is_some()
                && !scores
                    .iter()
                    .any(|(a, v)| a == &choice && Some(*v) == best_score)
            {
                below_max += 1;
            }
            if report {
                let mut plays = vec![];
                let mut casts = vec![];
                let mut runner = GameRunner::from_state(s.clone());
                let mut next = choice.clone();
                for _ in 0..256 {
                    let id = land(&next);
                    if let GameAction::CastSpell { object_id, .. } = &next {
                        casts.push(*object_id);
                    }
                    runner.act(next).unwrap();
                    if let Some(id) = id {
                        plays.push(id);
                    }
                    let state = runner.state();
                    if state.turn_number != s.turn_number
                        || matches!(state.waiting_for, WaitingFor::GameOver { .. })
                        || (state.phase == Phase::End
                            && state.stack.is_empty()
                            && matches!(state.waiting_for, WaitingFor::Priority { .. }))
                    {
                        break;
                    }
                    next = if matches!(state.waiting_for,WaitingFor::Priority{player} if player!=P0)
                    {
                        GameAction::PassPriority
                    } else {
                        let owner = state.waiting_for.acting_player().unwrap_or(P0);
                        choose_action(state, owner, &config, &mut rng).expect("turn continuation")
                    };
                }
                assert!(
                    runner.state().phase == Phase::End
                        || runner.state().turn_number != s.turn_number
                        || matches!(runner.state().waiting_for, WaitingFor::GameOver { .. })
                );
                let spent = runner.state().players[0].lands_played_this_turn;
                assert_eq!(spent, runner.state().lands_played_this_turn);
                let absent = issued
                    .iter()
                    .filter(|a| !scores.iter().any(|(b, _)| b == *a))
                    .collect::<Vec<_>>();
                let outcome = plays.first().map(|id| {
                    (
                        *id,
                        runner
                            .state()
                            .objects
                            .get(id)
                            .map(|o| (&o.name, o.zone, o.tapped)),
                    )
                });
                // CR 305.4: a hand land that reached the battlefield without an
                // applied land play was put there by an effect, so it is
                // reported apart from `plays`, beside the spells cast this turn.
                let placed = ids
                    .iter()
                    .filter(|id| !plays.contains(id))
                    .filter_map(|id| runner.state().objects.get(id).map(|o| (*id, o)))
                    .filter(|(_, o)| o.zone == Zone::Battlefield)
                    .map(|(id, o)| (id, &o.name, o.tapped))
                    .collect::<Vec<_>>();
                let cast_names = casts
                    .iter()
                    .map(|id| (*id, &s.objects[id].name))
                    .collect::<Vec<_>>();
                let board = s
                    .battlefield
                    .iter()
                    .map(|id| {
                        let o = &s.objects[id];
                        (*id, &o.name, o.controller, o.tapped)
                    })
                    .collect::<Vec<_>>();
                let hand = s.players[0]
                    .hand
                    .iter()
                    .map(|id| (*id, &s.objects[id].name))
                    .collect::<Vec<_>>();
                let better = match row.name {
                    "r2" | "r22" | "g1" => "Temple of Enlightenment",
                    "r6" => "Mosswort Bridge",
                    "r8" => "Temple of Plenty",
                    "r9" => "Tranquil Cove",
                    "r16" => "Forest",
                    "r26" | "r26b" => "Foreboding Ruins",
                    "r2b" => "Island",
                    "r6b" => "Forest",
                    "r8b" => "Animal Sanctuary",
                    "r9b" => "Exotic Orchard",
                    _ if row.label == NotRanked => "not ranked",
                    _ if row.best.is_empty() => "tie",
                    _ => &row.best.join(" or "),
                };
                println!("| {} {:?} {board:?} life {} | {hand:?} | {seed} | {issued:?} | beam {scores:?} absent {absent:?} | {choice:?} | {outcome:?} spent {spent} placed by effect {placed:?} casts {cast_names:?} | {:?} | {} / {} / {} | {better} |", row.name,s.phase,s.players[0].life,row.label,usize::from(selected.is_some()),usize::from(selected.is_none()),usize::from(inferior));
            }
        }
        eprintln!("ROW {} reverse={reverse} {:?} counts={counts:?} below_max={below_max} scores={scores:?}",row.name,row.label);
        results.push((counts, below_max, max_is_inferior, scores));
    }
    if !report && row.label != NotRanked {
        for ([lands, _, inferior], below_max, max_is_inferior, scores) in results {
            assert!(!max_is_inferior, "{} inferior maximum {scores:?}", row.name);
            assert_eq!(inferior, 0, "{} {scores:?}", row.name);
            assert_eq!(below_max, 0, "{} {scores:?}", row.name);
            assert!(lands > 0, "{}", row.name);
            if row.label == Fix {
                assert!(lands >= 16, "{} {lands}", row.name);
            }
        }
    }
}

#[test]
fn face_down_armor_and_vanilla_control() {
    let witness = Row {
        name: "armor",
        board: &[],
        lands: &["Forest", "Dimir Guildgate"],
        spells: &[],
        label: NotRanked,
        best: &[],
    };
    run(&witness, false);
    run(
        &Row {
            name: "armor_control",
            label: Control,
            best: &["Dimir Guildgate"],
            ..witness
        },
        false,
    );
}

#[test]
fn fixes_are_nonempty() {
    assert!(ROWS.iter().any(|r| r.label == Fix && !r.best.is_empty()));
}

#[test]
#[ignore = "Report the count inside the blocking filter separately"]
fn kraken_filter_observation() {
    let row = Row {
        name: "kraken",
        board: &["Island", "Island", "Kraken of the Straits"],
        lands: &["Island", "Dimir Guildgate"],
        spells: &[],
        label: NotRanked,
        best: &[],
    };
    let cfg =
        create_config_for_players(AiDifficulty::Hard, Platform::Native, 2).into_measurement(42);
    for reverse in [false, true] {
        let (state, ids, _) = position(&row, reverse);
        let mut counts = [0; 3];
        for seed in 0..64 {
            let action =
                choose_action(&state, P0, &cfg, &mut SmallRng::seed_from_u64(seed)).unwrap();
            let index = land(&action)
                .and_then(|id| ids.iter().position(|x| *x == id))
                .unwrap_or(2);
            counts[index] += 1;
        }
        eprintln!("KRAKEN {reverse} Island/Guildgate/other {counts:?}");
    }
}
