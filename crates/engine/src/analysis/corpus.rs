//! Shared combo-corpus harness: the acceptance corpus + the bespoke driver
//! toolkit, parameterized on a `&CardDatabase` so BOTH the `#[cfg(test)]`
//! acceptance suite (`corpus_tests`) and the `combo-verify` CLI drive ONE shared
//! implementation. Gated `#[cfg(any(test, feature = "combo-verify"))]`, so it is
//! excluded from the shipped lib / WASM surface (no game behavior change).
//!
//! Zero game logic lives here: each row's driver plays its cards through `apply()` and
//! reads what the engine decided (its loop offer, its game end, or the confirmer's verdict
//! on the newest named span). The CLI is a thin formatter over [`drive_row`].
//!
//! The single test-only dependency the old `#[cfg(test)] mod corpus_tests` carried
//! (`card_db()` → `test_support::shared_card_db()`, a `#![cfg(test)]` module) is
//! removed here by threading `db: &CardDatabase` through every driver. The
//! `#[cfg(test)]` tests pass the committed fixture; the CLI passes the full export.

use std::sync::LazyLock;

use crate::analysis::resource::{
    BoardDelta, ObjectGrowthVerdict, ResidualPermanent, ResourceAxis, ResourceVector,
    SignatureScope,
};
#[cfg(test)]
use crate::analysis::{detect_loop, LoopProbe};
use crate::analysis::{IterationCount, LoopCertificate, WinKind};
use crate::database::CardDatabase;
use crate::game::object_reads::Reader;
use crate::game::period_confirm::{OfferRefusal, OutcomeSource};
use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
use crate::game::scenario_db::GameScenarioDbExt;
use crate::types::ability::{AbilityDefinition, AbilityKind, TargetRef};
use crate::types::actions::{GameAction, PrecastCopyShortcutResponse};
use crate::types::counter::CounterType;
use crate::types::game_state::{
    AutoMayChoice, CastPaymentMode, GameEnd, GameEndCause, GameState, LoopDetectionMode,
    ManaChoice, ManaChoicePrompt, PriorityPassingMode, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::{ManaColor, ManaType};
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

// ===========================================================================
// Data layer: the corpus.
// ===========================================================================

/// One row of the acceptance corpus: a combo, its documented unbounded resource
/// family, the expected [`WinKind`], and its driver or the card that gates it.
///
/// Fields are `pub(crate)` so the `#[cfg(test)]` meta-tests can read them
/// directly; the external (CLI) consumer reads a derived [`RowReport`], never a
/// `ComboRow`.
pub struct ComboRow {
    /// Combo name (cards), for diagnostics.
    pub(crate) name: &'static str,
    /// The exact card names that make up this combo, as they appear in the
    /// card-data export. The corpus test loads each of these from the real export
    /// to confirm the combo is *available* (every card present + implemented).
    pub(crate) cards: &'static [&'static str],
    /// The unbounded-resource *family* the combo produces (the §12 "Category"
    /// column). The detector must name ≥1 axis of this family.
    pub(crate) family: ResourceFamily,
    /// The expected `WinKind` once the loop is driven.
    pub(crate) win_kind: WinKind,
    pub(crate) spec: RowSpec,
}

/// The §12 unbounded-resource families, mapped to the concrete [`ResourceAxis`]
/// the detector reports. Keeps the corpus table declarative.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
pub enum ResourceFamily {
    Mana,
    Tokens,
    Damage,
    Drain,
    Mill,
    Death,
    Landfall,
    Draw,
    DrawDamage,
    Combat,
    Turns,
    Counters,
    Proliferate,
    Engine,
}

/// A row's driver and what it must read, or the unimplemented card that gates the row.
pub(crate) enum RowSpec {
    Driven {
        expect: Expect,
        driver: fn(&CardDatabase) -> Option<Driven>,
    },
    Gated(&'static str),
}

/// What a row's driver must read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// CR 733.2a: the loop offered at the count its cards bound it at.
    Offer(IterationCount),
    /// CR 104.1: the game end the loop detector declares: `Some` the winner, from the opponent's
    /// recorded falling life (CR 704.5a), or `None`, a draw for a loop of mandatory actions
    /// (CR 104.4b).
    DetectorDeclaredEnd { winner: Option<PlayerId> },
    /// CR 733.2a: the refusal the rules require, derived from the cards: a final reading, not a
    /// deferral.
    RulesRefusal(OfferRefusal),
    /// What the driver reads in place of that offer.
    Deferred(Deferral),
}

/// What a deferred row's driver reads in place of its card-derived offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deferral {
    Refused(OfferRefusal),
    NotReached(NotReached),
    OfferedOther {
        count: IterationCount,
        win_kind: Option<WinKind>,
        /// The offered span's resource change across one repetition.
        delta: Box<ResourceVector>,
        /// The offered span's residual board change.
        residual: BoardDelta,
    },
    NotALoop,
}

/// Why a driver read no confirmer verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotReached {
    NoSpanNamed,
}

/// What a driver read at its last frame.
#[derive(Debug, Clone)]
pub enum Driven {
    Offered {
        certificate: Box<LoopCertificate>,
        count: IterationCount,
    },
    Refused(OfferRefusal),
    NoSpanNamed,
    /// The confirmer confirmed the newest span, which the engine did not offer.
    SpanConfirmed,
    /// A control's cards resolved (its reach guard holds) and its step named no span.
    Resolved,
    GameOver {
        winner: Option<PlayerId>,
        /// What ended the game.
        cause: GameEndCause,
        /// The winner's unbounded axes the loop detector marked falling; empty for a game end no
        /// detector declared.
        falling: Vec<ResourceAxis>,
    },
}

/// Why a drive stopped before a reading.
#[derive(Debug)]
#[allow(dead_code)] // Read through `Debug` when a test panics with the failure.
pub(crate) enum DriveFailure {
    /// The engine rejected the driver's action.
    Rejected {
        action: Box<GameAction>,
        error: Box<crate::game::engine::EngineError>,
    },
    /// The driver acted to its budget without P0 getting priority after its stop.
    Exhausted,
}

impl Deferral {
    /// Whether `driven` is the reading this deferral declares.
    pub(crate) fn measured_by(&self, driven: &Driven) -> bool {
        match self {
            Deferral::Refused(refusal) => {
                matches!(driven, Driven::Refused(read) if read == refusal)
            }
            Deferral::NotReached(NotReached::NoSpanNamed) => {
                matches!(driven, Driven::NoSpanNamed)
            }
            Deferral::OfferedOther {
                count,
                win_kind,
                delta,
                residual,
            } => matches!(
                driven,
                Driven::Offered { certificate, count: read }
                    if read == count
                        && certificate.win_kind == *win_kind
                        && certificate.per_cycle.as_ref().map(|signature| &signature.period.delta)
                            == Some(&**delta)
                        && certificate.residual_board_delta == *residual
            ),
            Deferral::NotALoop => matches!(driven, Driven::Resolved),
        }
    }
}

fn offer(count: u32, driver: fn(&CardDatabase) -> Option<Driven>) -> RowSpec {
    RowSpec::Driven {
        expect: Expect::Offer(IterationCount::Fixed(count)),
        driver,
    }
}

fn deferred(deferral: Deferral, driver: fn(&CardDatabase) -> Option<Driven>) -> RowSpec {
    RowSpec::Driven {
        expect: Expect::Deferred(deferral),
        driver,
    }
}

fn refused(refusal: OfferRefusal, driver: fn(&CardDatabase) -> Option<Driven>) -> RowSpec {
    deferred(Deferral::Refused(refusal), driver)
}

fn rules_refusal(refusal: OfferRefusal, driver: fn(&CardDatabase) -> Option<Driven>) -> RowSpec {
    RowSpec::Driven {
        expect: Expect::RulesRefusal(refusal),
        driver,
    }
}

fn declared_end(winner: Option<PlayerId>, driver: fn(&CardDatabase) -> Option<Driven>) -> RowSpec {
    RowSpec::Driven {
        expect: Expect::DetectorDeclaredEnd { winner },
        driver,
    }
}

/// The count of a loop none of whose cards bounds its repetitions.
const UNBOUNDED: u32 = crate::game::engine::MAX_SHORTCUT_CYCLES;

/// The full acceptance corpus.
pub(crate) static CORPUS: LazyLock<Vec<ComboRow>> = LazyLock::new(|| {
    use ObjectGrowthVerdict::ResourceRecurrence;
    use OfferRefusal::{Cover, UnanswerablePrompt};
    const HIDDEN_CARD: OfferRefusal = OfferRefusal::UnpredictableOutcome {
        source: OutcomeSource::HiddenCard,
    };
    vec![
        ComboRow {
            name: "Heliod, Sun-Crowned + Walking Ballista",
            cards: &["Heliod, Sun-Crowned", "Walking Ballista"],
            family: ResourceFamily::Damage,
            win_kind: WinKind::LethalDamage,
            spec: offer(19, drive_heliod_ballista),
        },
        ComboRow {
            name: "Kilo, Apogee Mind + Freed from the Real + Relic of Legends + Scheming Aspirant",
            cards: &[
                "Kilo, Apogee Mind",
                "Freed from the Real",
                "Relic of Legends",
                "Scheming Aspirant",
            ],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(9, drive_kilo_aspirant),
        },
        ComboRow {
            name: "Doc Aurlock, Grizzled Genius + Aang, Swift Savior + Appa, Steadfast Guardian",
            cards: &[
                "Doc Aurlock, Grizzled Genius",
                "Aang, Swift Savior",
                "Appa, Steadfast Guardian",
            ],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_doc_aang_appa),
        },
        ComboRow {
            name: "Basalt Monolith + Rings of Brighthearth",
            cards: &["Basalt Monolith", "Rings of Brighthearth"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_basalt_rings_offer),
        },
        ComboRow {
            name: "Grim Monolith + Power Artifact",
            cards: &["Grim Monolith", "Power Artifact"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_grim_power),
        },
        ComboRow {
            name: "Palinchron + Deadeye Navigator",
            cards: &["Palinchron", "Deadeye Navigator"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_palinchron_deadeye),
        },
        ComboRow {
            name: "Devoted Druid + Vizier of Remedies",
            cards: &["Devoted Druid", "Vizier of Remedies"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_druid_vizier),
        },
        ComboRow {
            name: "Dramatic Reversal + Isochron Scepter",
            cards: &["Dramatic Reversal", "Isochron Scepter"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_scepter_reversal),
        },
        ComboRow {
            name: "Pili-Pala + Grand Architect",
            cards: &["Pili-Pala", "Grand Architect"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_pili_architect),
        },
        ComboRow {
            name: "Bloom Tender + Freed from the Real",
            cards: &["Bloom Tender", "Freed from the Real"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_bloom_freed),
        },
        ComboRow {
            name: "Priest of Titania + Umbral Mantle",
            cards: &["Priest of Titania", "Umbral Mantle"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_priest_mantle),
        },
        ComboRow {
            name: "Dockside Extortionist + Temur Sabertooth",
            cards: &["Dockside Extortionist", "Temur Sabertooth"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_dockside_sabertooth),
        },
        ComboRow {
            name: "Selvala, Heart of the Wilds + Staff of Domination",
            cards: &["Selvala, Heart of the Wilds", "Staff of Domination"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_selvala_staff),
        },
        ComboRow {
            name: "Faeburrow Elder + Pemmin's Aura",
            cards: &["Faeburrow Elder", "Pemmin's Aura"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_faeburrow_pemmin),
        },
        ComboRow {
            name: "Marwyn, the Nurturer + Sword of the Paruns",
            cards: &["Marwyn, the Nurturer", "Sword of the Paruns"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_marwyn_sword),
        },
        ComboRow {
            name: "Mikaeus, the Unhallowed + Triskelion",
            cards: &["Mikaeus, the Unhallowed", "Triskelion"],
            family: ResourceFamily::Damage,
            win_kind: WinKind::LethalDamage,
            spec: offer(9, drive_mikaeus_triskelion),
        },
        ComboRow {
            name: "Sanguine Bond + Exquisite Blood",
            cards: &["Sanguine Bond", "Exquisite Blood"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: declared_end(Some(P0), drive_sanguine_exquisite),
        },
        ComboRow {
            name: "Marauding Blight-Priest + Bloodthirsty Conqueror",
            cards: &["Marauding Blight-Priest", "Bloodthirsty Conqueror"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: declared_end(Some(P0), drive_blight_priest_conqueror),
        },
        ComboRow {
            name: "Niv-Mizzet, the Firemind + Curiosity",
            cards: &["Niv-Mizzet, the Firemind", "Curiosity"],
            family: ResourceFamily::DrawDamage,
            win_kind: WinKind::LethalDamage,
            spec: offer(18, drive_firemind_curiosity),
        },
        ComboRow {
            name: "Blasphemous Act + Repercussion",
            cards: &["Blasphemous Act", "Repercussion"],
            family: ResourceFamily::Damage,
            win_kind: WinKind::LethalDamage,
            spec: deferred(Deferral::NotALoop, drive_blasphemous_repercussion),
        },
        ComboRow {
            name: "Professor Onyx + Chain of Smog",
            cards: &["Professor Onyx", "Chain of Smog"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(8, drive_onyx_smog),
        },
        ComboRow {
            name: "Witherbloom Apprentice + Chain of Smog",
            cards: &["Witherbloom Apprentice", "Chain of Smog"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(18, drive_witherbloom_smog),
        },
        ComboRow {
            name: "Kiki-Jiki, Mirror Breaker + Zealous Conscripts",
            cards: &["Kiki-Jiki, Mirror Breaker", "Zealous Conscripts"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_kiki_conscripts),
        },
        ComboRow {
            name: "Splinter Twin + Deceiver Exarch",
            cards: &["Splinter Twin", "Deceiver Exarch"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_twin_exarch),
        },
        ComboRow {
            name: "Midnight Guard + Presence of Gond",
            cards: &["Midnight Guard", "Presence of Gond"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_guard_gond),
        },
        ComboRow {
            name: "Scurry Oak + Ivy Lane Denizen",
            cards: &["Scurry Oak", "Ivy Lane Denizen"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_oak_denizen),
        },
        ComboRow {
            name: "Dualcaster Mage + Twinflame",
            cards: &["Dualcaster Mage", "Twinflame"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_dualcaster_twinflame),
        },
        ComboRow {
            name: "Felidar Guardian + Saheeli Rai",
            cards: &["Felidar Guardian", "Saheeli Rai"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_felidar_saheeli),
        },
        ComboRow {
            name: "Basking Broodscale + Rosie Cotton of South Lane",
            cards: &["Basking Broodscale", "Rosie Cotton of South Lane"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_broodscale_rosie),
        },
        ComboRow {
            name: "Ratadrabik of Urborg + Boromir, Warden of the Tower",
            cards: &["Ratadrabik of Urborg", "Boromir, Warden of the Tower"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(OfferRefusal::NoAxis, drive_ratadrabik_boromir),
        },
        ComboRow {
            name: "Niv-Mizzet, Parun + Ophidian Eye",
            cards: &["Niv-Mizzet, Parun", "Ophidian Eye"],
            family: ResourceFamily::DrawDamage,
            win_kind: WinKind::LethalDamage,
            spec: offer(18, drive_parun_ophidian),
        },
        ComboRow {
            name: "Narset's Reversal + Twinning Staff + Archmage Emeritus",
            cards: &["Narset's Reversal", "Twinning Staff", "Archmage Emeritus"],
            family: ResourceFamily::Draw,
            win_kind: WinKind::Advantage,
            spec: offer(9, drive_reversal_staff_emeritus),
        },
        ComboRow {
            name: "Aggravated Assault + Sword of Feast and Famine",
            cards: &["Aggravated Assault", "Sword of Feast and Famine"],
            family: ResourceFamily::Combat,
            win_kind: WinKind::LethalDamage,
            spec: offer(3, drive_assault_sword),
        },
        ComboRow {
            name: "Combat Celebrant + Helm of the Host",
            cards: &["Combat Celebrant", "Helm of the Host"],
            family: ResourceFamily::Combat,
            win_kind: WinKind::LethalDamage,
            spec: offer(49, drive_celebrant_helm),
        },
        ComboRow {
            name: "Time Sieve + Thopter Assembly",
            cards: &["Time Sieve", "Thopter Assembly"],
            family: ResourceFamily::Turns,
            win_kind: WinKind::Advantage,
            spec: offer(23, drive_sieve_assembly),
        },
        ComboRow {
            name: "Springheart Nantuko + Dryad Arbor + Lotus Cobra + Tireless Provisioner",
            cards: &[
                "Springheart Nantuko",
                "Dryad Arbor",
                "Lotus Cobra",
                "Tireless Provisioner",
            ],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_nantuko_arbor),
        },
        ComboRow {
            name: "Ashaya, Soul of the Wild + Quirion Ranger + Lotus Cobra",
            cards: &["Ashaya, Soul of the Wild", "Quirion Ranger", "Lotus Cobra"],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_ashaya_ranger),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: offer(18, drive_scute_coralhelm),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, a library of Forests, Islands and Grizzly Bears",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: offer(5, drive_scute_coralhelm_mixed_library),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, stopped at three lands",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: refused(
                Cover(ResourceRecurrence(None)),
                drive_scute_coralhelm_three_lands,
            ),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, from two lands",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: offer(18, drive_scute_coralhelm_two_lands),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, the top revealed by Courser of Kruphix",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
                "Courser of Kruphix",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_scute_coralhelm_courser),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, searched under an opponent's Aven Mindcensor",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
                "Aven Mindcensor",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_scute_coralhelm_mindcensor),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, the searched library milled by Icetill Explorer",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
                "Icetill Explorer",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_scute_coralhelm_icetill),
        },
        ComboRow {
            name: "Scute Swarm + Retreat to Coralhelm + Wight of the Reliquary, the searched library milled by its own Hedron Crab",
            cards: &[
                "Scute Swarm",
                "Retreat to Coralhelm",
                "Wight of the Reliquary",
                "Hedron Crab",
            ],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_scute_coralhelm_crab),
        },
        ComboRow {
            name: "Worldgorger Dragon + Animate Dead",
            cards: &["Worldgorger Dragon", "Animate Dead"],
            family: ResourceFamily::Engine,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_worldgorger_animate),
        },
        ComboRow {
            name: "Food Chain + Eternal Scourge",
            cards: &["Food Chain", "Eternal Scourge"],
            family: ResourceFamily::Engine,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_food_chain_scourge_offer),
        },
        ComboRow {
            name: "Tidespout Tyrant + Sol Ring + Ornithopter",
            cards: &["Tidespout Tyrant", "Sol Ring", "Ornithopter"],
            family: ResourceFamily::Engine,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_tyrant_sol_ring),
        },
        ComboRow {
            name: "Aetherflux Reservoir + Bolas's Citadel + Sensei's Divining Top",
            cards: &[
                "Aetherflux Reservoir",
                "Bolas's Citadel",
                "Sensei's Divining Top",
            ],
            family: ResourceFamily::Draw,
            win_kind: WinKind::Advantage,
            spec: offer(29, drive_aetherflux_citadel),
        },
        ComboRow {
            name: "Abdel Adrian + Restoration Angel + Ephemerate",
            cards: &[
                "Abdel Adrian, Gorion's Ward",
                "Restoration Angel",
                "Ephemerate",
            ],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_abdel_restoration),
        },
        ComboRow {
            name: "Underworld Breach + Lion's Eye Diamond + Brain Freeze",
            cards: &["Underworld Breach", "Lion's Eye Diamond", "Brain Freeze"],
            family: ResourceFamily::Mill,
            win_kind: WinKind::Decking,
            spec: refused(UnanswerablePrompt, drive_breach_diamond),
        },
        ComboRow {
            name: "Gravecrawler + Phyrexian Altar + Blood Artist",
            cards: &["Gravecrawler", "Phyrexian Altar", "Blood Artist"],
            family: ResourceFamily::Death,
            win_kind: WinKind::LethalDamage,
            spec: offer(59, drive_altar_blood_artist_offer),
        },
        ComboRow {
            name: "Karmic Guide + Reveillark + Viscera Seer + Blood Artist",
            cards: &[
                "Karmic Guide",
                "Reveillark",
                "Viscera Seer",
                "Blood Artist",
            ],
            family: ResourceFamily::Death,
            win_kind: WinKind::LethalDamage,
            spec: offer(9, drive_guide_reveillark),
        },
        ComboRow {
            name: "Chatterfang + Warren Soultrader + Academy Manufactor",
            cards: &[
                "Chatterfang, Squirrel General",
                "Warren Soultrader",
                "Academy Manufactor",
            ],
            family: ResourceFamily::Death,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_chatterfang_soultrader),
        },
        ComboRow {
            name: "Nim Deathmantle + Ashnod's Altar + Cathodion",
            cards: &["Nim Deathmantle", "Ashnod's Altar", "Cathodion"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_nim_cathodion),
        },
        ComboRow {
            name: "Thopter Foundry + Sword of the Meek + Krark-Clan Ironworks",
            cards: &[
                "Thopter Foundry",
                "Sword of the Meek",
                "Krark-Clan Ironworks",
            ],
            family: ResourceFamily::Engine,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_foundry_ironworks),
        },
        ComboRow {
            name: "Spike Feeder + Archangel of Thune",
            cards: &["Spike Feeder", "Archangel of Thune"],
            family: ResourceFamily::Counters,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_spike_archangel),
        },
        ComboRow {
            name: "Earthcraft + Squirrel Nest",
            cards: &["Earthcraft", "Squirrel Nest"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_earthcraft_nest),
        },
        ComboRow {
            name: "Grindstone + Painter's Servant",
            cards: &["Grindstone", "Painter's Servant"],
            family: ResourceFamily::Mill,
            win_kind: WinKind::Decking,
            spec: deferred(Deferral::NotALoop, drive_grindstone_painter),
        },
        ComboRow {
            name: "Helm of Obedience + Rest in Peace",
            cards: &["Helm of Obedience", "Rest in Peace"],
            family: ResourceFamily::Mill,
            win_kind: WinKind::Decking,
            spec: RowSpec::Gated("Helm of Obedience"),
        },
        ComboRow {
            name: "Food Chain + Squee, the Immortal",
            cards: &["Food Chain", "Squee, the Immortal"],
            family: ResourceFamily::Engine,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_food_chain_squee_offer),
        },
        ComboRow {
            name: "Phyrexian Altar + Gravecrawler + Altar of the Brood",
            cards: &["Phyrexian Altar", "Gravecrawler", "Altar of the Brood"],
            family: ResourceFamily::Mill,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_altar_brood_offer),
        },
        ComboRow {
            name: "Phyrexian Altar + Gravecrawler + Zulaport Cutthroat",
            cards: &["Phyrexian Altar", "Gravecrawler", "Zulaport Cutthroat"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(19, drive_altar_zulaport_offer),
        },
        ComboRow {
            name: "Grove of the Burnwillows + Tainted Remedy + Marvin, Murderous Mimic + Pili-Pala + Nature's Revolt",
            cards: &[
                "Grove of the Burnwillows",
                "Tainted Remedy",
                "Marvin, Murderous Mimic",
                "Pili-Pala",
                "Nature's Revolt",
            ],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(19, drive_grove_marvin_offer),
        },
        ComboRow {
            name: "Hellkite Charger + Bear Umbra",
            cards: &["Hellkite Charger", "Bear Umbra"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(4, drive_charger_umbra_offer),
        },
        ComboRow {
            name: "Najeela, the Blade-Blossom + Urtet, Remnant of Memnarch + Sinister Monolith",
            cards: &[
                "Najeela, the Blade-Blossom",
                "Urtet, Remnant of Memnarch",
                "Sinister Monolith",
            ],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: offer(18, drive_najeela_urtet_offer),
        },
        ComboRow {
            name: "Archaeomancer + Mnemonic Wall + Time Warp + Ghostly Flicker",
            cards: &[
                "Archaeomancer",
                "Mnemonic Wall",
                "Time Warp",
                "Ghostly Flicker",
            ],
            family: ResourceFamily::Turns,
            win_kind: WinKind::Advantage,
            spec: offer(24, drive_archaeomancer_time_warp_offer),
        },
        ComboRow {
            name: "Displacer Kitten + Blazing Firesinger",
            cards: &["Displacer Kitten", "Blazing Firesinger"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_kitten_firesinger_offer),
        },
        ComboRow {
            name: "Pitiless Plunderer + Spawning Pit + Doubling Season",
            cards: &["Pitiless Plunderer", "Spawning Pit", "Doubling Season"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_plunderer_pit_season),
        },
        ComboRow {
            name: "Chulane, Teller of Tales + Selvala, Heart of the Wilds + Village Bell-Ringer",
            cards: &[
                "Chulane, Teller of Tales",
                "Selvala, Heart of the Wilds",
                "Village Bell-Ringer",
            ],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(29, drive_chulane_selvala_bell_ringer),
        },
        ComboRow {
            name: "Carrion Feeder + Karmic Guide + Abdel Adrian, Gorion's Ward",
            cards: &[
                "Carrion Feeder",
                "Karmic Guide",
                "Abdel Adrian, Gorion's Ward",
            ],
            family: ResourceFamily::Counters,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_feeder_guide_abdel),
        },
        ComboRow {
            name: "Krenko, Mob Boss + Aggravated Assault + Phyrexian Altar",
            cards: &["Krenko, Mob Boss", "Aggravated Assault", "Phyrexian Altar"],
            family: ResourceFamily::Combat,
            win_kind: WinKind::Advantage,
            spec: deferred(
                // Phyrexian Altar sacrifices one Goblin token for one red mana.
                Deferral::OfferedOther {
                    count: IterationCount::Fixed(3),
                    win_kind: None,
                    delta: Box::new(ResourceVector {
                        mana: std::collections::BTreeMap::from([((P0, ManaType::Red), 1)]),
                        ..ResourceVector::default()
                    }),
                    residual: BoardDelta {
                        added: vec![],
                        removed: vec![ResidualPermanent {
                            oracle_id: String::new(),
                            controller: P0,
                            tapped: false,
                        }],
                    },
                },
                drive_krenko_assault_altar,
            ),
        },
        ComboRow {
            name: "Kenrith, the Returned King + Phyrexian Altar + Palinchron",
            cards: &["Kenrith, the Returned King", "Phyrexian Altar", "Palinchron"],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_kenrith_altar_palinchron),
        },
        ComboRow {
            name: "Slimefoot, the Stowaway + Ashnod's Altar + Anointed Procession",
            cards: &[
                "Slimefoot, the Stowaway",
                "Ashnod's Altar",
                "Anointed Procession",
            ],
            family: ResourceFamily::Damage,
            win_kind: WinKind::LethalDamage,
            spec: offer(9, drive_slimefoot_altar_procession),
        },
        ComboRow {
            name: "Emiel the Blessed + Su-Chi + Kiki-Jiki, Mirror Breaker + Altar of Dementia",
            cards: &[
                "Emiel the Blessed",
                "Su-Chi",
                "Kiki-Jiki, Mirror Breaker",
                "Altar of Dementia",
            ],
            family: ResourceFamily::Mill,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_emiel_suchi_kiki_dementia),
        },
        ComboRow {
            name: "Breya, Etherium Shaper + Eldrazi Displacer + Krark-Clan Ironworks",
            cards: &[
                "Breya, Etherium Shaper",
                "Eldrazi Displacer",
                "Krark-Clan Ironworks",
            ],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_breya_displacer_ironworks),
        },
        ComboRow {
            name: "Gravecrawler + Pitiless Plunderer + Goblin Bombardment",
            cards: &["Gravecrawler", "Pitiless Plunderer", "Goblin Bombardment"],
            family: ResourceFamily::Damage,
            win_kind: WinKind::LethalDamage,
            spec: offer(19, drive_gravecrawler_plunderer_bombardment),
        },
        ComboRow {
            name: "Luminous Broodmoth + Solemnity + Altar of Dementia",
            cards: &["Luminous Broodmoth", "Solemnity", "Altar of Dementia"],
            family: ResourceFamily::Mill,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_broodmoth_solemnity_dementia),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_drake_earthcraft_chulane),
        },
        ComboRow {
            name: "Worldgorger Dragon + Animate Dead, no mana taken",
            cards: &["Worldgorger Dragon", "Animate Dead"],
            family: ResourceFamily::Engine,
            win_kind: WinKind::Advantage,
            spec: declared_end(None, drive_worldgorger_mandatory),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Torens, Fist of the Angels",
            cards: &["Shrieking Drake", "Earthcraft", "Torens, Fist of the Angels"],
            family: ResourceFamily::Tokens,
            win_kind: WinKind::Advantage,
            spec: offer(UNBOUNDED, drive_drake_earthcraft_torens),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the land drop declined",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Draw,
            win_kind: WinKind::Advantage,
            spec: offer(29, drive_drake_earthcraft_chulane_declined),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the drawn Island put over a held Forest",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_drake_earthcraft_chulane_over_forest),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the held Island put",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: refused(UnanswerablePrompt, drive_drake_earthcraft_chulane_held_island),
        },
        ComboRow {
            name: "Chulane, Teller of Tales + Selvala, Heart of the Wilds + Village Bell-Ringer, the land drop accepted",
            cards: &[
                "Chulane, Teller of Tales",
                "Selvala, Heart of the Wilds",
                "Village Bell-Ringer",
            ],
            family: ResourceFamily::Mana,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_chulane_selvala_bell_ringer_accepted),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the drawn Island put over two held Forests",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_drake_earthcraft_chulane_over_two_forests),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the land drop remembered as accepted",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Landfall,
            win_kind: WinKind::Advantage,
            spec: rules_refusal(HIDDEN_CARD, drive_drake_earthcraft_chulane_remembered_accept),
        },
        ComboRow {
            name: "Shrieking Drake + Earthcraft + Chulane, Teller of Tales, the land drop remembered as declined",
            cards: &["Shrieking Drake", "Earthcraft", "Chulane, Teller of Tales"],
            family: ResourceFamily::Draw,
            win_kind: WinKind::Advantage,
            spec: offer(28, drive_drake_earthcraft_chulane_remembered_decline),
        },
        ComboRow {
            name: "Aggravated Assault + Sword of Feast and Famine + Braulios of Pheres Band, the land drop accepted",
            cards: &[
                "Aggravated Assault",
                "Sword of Feast and Famine",
                "Braulios of Pheres Band",
            ],
            family: ResourceFamily::Combat,
            win_kind: WinKind::LethalDamage,
            spec: rules_refusal(HIDDEN_CARD, drive_assault_sword_braulios),
        },
        ComboRow {
            name: "Hellkite Charger + Bear Umbra + Braulios of Pheres Band, the land drop accepted",
            cards: &["Hellkite Charger", "Bear Umbra", "Braulios of Pheres Band"],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: rules_refusal(HIDDEN_CARD, drive_charger_umbra_braulios),
        },
        ComboRow {
            name: "Hellkite Charger + Bear Umbra + Braulios of Pheres Band + Sword of Feast and Famine, the land drop accepted on a standing auto-pass",
            cards: &[
                "Hellkite Charger",
                "Bear Umbra",
                "Braulios of Pheres Band",
                "Sword of Feast and Famine",
            ],
            family: ResourceFamily::Drain,
            win_kind: WinKind::LethalDamage,
            spec: rules_refusal(HIDDEN_CARD, drive_charger_sword_braulios_standing),
        },
    ]
});

/// Whether `axis` belongs to `family` (color/opponent/counter-class agnostic) for a loop
/// `proposer` proposes. Shared single authority: the CLI classifier ([`classify_status`]) and the
/// `#[cfg(test)]` `assert_combo` both use it to decide whether a driven certificate names a
/// documented-family axis.
pub(crate) fn family_matches_axis(
    family: ResourceFamily,
    axis: &ResourceAxis,
    proposer: PlayerId,
) -> bool {
    use ResourceAxis as A;
    use ResourceFamily as F;
    match family {
        F::Mana => match axis {
            A::Mana(..) => true,
            A::Life(_)
            | A::DamageDealt(_)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Tokens => match axis {
            A::TokensCreated => true,
            A::Mana(..)
            | A::Life(_)
            | A::DamageDealt(_)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        // CR 120.3a: damage dealt to a player without infect causes that player to lose that
        // much life, so an opponent's falling life is the damage family's axis too.
        F::Damage | F::DrawDamage => match axis {
            A::DamageDealt(_) => true,
            A::Life(seat) => *seat != proposer,
            A::Mana(..)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Drain => match axis {
            A::Life(_) | A::DamageDealt(_) => true,
            A::Mana(..)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Mill => match axis {
            A::LibraryDelta(_) => true,
            A::Mana(..)
            | A::Life(_)
            | A::DamageDealt(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Death => match axis {
            A::Life(_)
            | A::DamageDealt(_)
            | A::TokensCreated
            | A::DeathTriggers
            | A::LtbTriggers
            | A::SacTriggers => true,
            A::Mana(..)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::EtbTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        // CR 701.23a: a landfall loop that searches for its lands searches its controller's
        // library, so the proposer's falling library is the landfall family's axis too.
        F::Landfall => match axis {
            A::Mana(..) | A::LandfallTriggers | A::EtbTriggers => true,
            A::LibraryDelta(seat) => *seat == proposer,
            A::Life(_)
            | A::DamageDealt(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        // CR 121.1: a draw moves the top card of its drawer's library, so the proposer's falling
        // library is the draw family's axis too.
        F::Draw => match axis {
            A::DamageDealt(_) | A::CardsDrawn => true,
            A::LibraryDelta(seat) => *seat == proposer,
            A::Mana(..)
            | A::Life(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Combat => match axis {
            A::CombatPhases => true,
            A::Mana(..)
            | A::Life(_)
            | A::DamageDealt(_)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Turns => match axis {
            A::ExtraTurns => true,
            A::Mana(..)
            | A::Life(_)
            | A::DamageDealt(_)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Counters => match axis {
            A::Life(_) | A::Counter(_, _) => true,
            A::Mana(..)
            | A::DamageDealt(_)
            | A::LibraryDelta(_)
            | A::Trigger(_)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Proliferate => match axis {
            A::Trigger(_) => true,
            A::Mana(..)
            | A::Life(_)
            | A::DamageDealt(_)
            | A::LibraryDelta(_)
            | A::Counter(_, _)
            | A::TokensCreated
            | A::CardsDrawn
            | A::Casts
            | A::LandfallTriggers
            | A::CombatPhases
            | A::ExtraTurns
            | A::DeathTriggers
            | A::EtbTriggers
            | A::LtbTriggers
            | A::SacTriggers
            | A::Poison(_)
            | A::Energy(_) => false,
        },
        F::Engine => true, // engine combos pump heterogeneous axes (mana/ETB/tokens/…)
    }
}

// ===========================================================================
// CLI classification surface (tooling types — NOT engine enums).
// ===========================================================================

/// Per-row classification result of [`drive_row`].
#[derive(Debug)]
pub enum RowStatus {
    /// Driven to an offer or a detector-declared win whose cert/family/win_kind match the row, or
    /// to the detector's draw the row declares, whose `win_kind` is copied from the row.
    Confirmed {
        unbounded: Vec<ResourceAxis>,
        win_kind: WinKind,
        by: Confirmation,
    },
    /// The driver's reading disagrees with its row — a regression.
    Failed { detail: String },
    /// Card-gated on an unimplemented card.
    Gated { card: &'static str },
    /// The driver read the deferral its row declares.
    Deferred { deferral: Deferral },
}

/// What confirmed a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    /// The engine offered the loop (CR 733.2a).
    Offered,
    /// CR 104.1: the loop detector declared the game's end: `Some` the winner, from the opponent's
    /// recorded falling life (CR 704.5a), or `None`, a draw (CR 104.4b).
    DetectorDeclaredEnd { winner: Option<PlayerId> },
    /// CR 733.2a: the engine refused the shortcut as the rules require.
    RulesRefusal,
}

/// The derived, read-only report the CLI consumes for one corpus row.
#[derive(Debug)]
pub struct RowReport {
    pub name: &'static str,
    pub expected_family: ResourceFamily,
    pub expected_win_kind: WinKind,
    pub status: RowStatus,
}

/// Number of rows in the corpus.
pub fn corpus_len() -> usize {
    CORPUS.len()
}

/// The row at `idx` (panics if out of range — callers iterate `0..corpus_len()`).
pub fn row(idx: usize) -> &'static ComboRow {
    &CORPUS[idx]
}

/// Classify an offered certificate against the row's spec.
///
/// A certificate confirms the row ONLY when its `win_kind` matches AND it names ≥1
/// axis of the documented family. A `None` outcome (no certificate) or any spec
/// mismatch is a `Failed` — this is the comparison the revert-probe pins: dropping
/// the `win_kind == row.win_kind && family_matches_axis(..)` check (rubber-stamping
/// any `Some(cert)`), or treating `None` as confirmed, flips a Failed to Confirmed.
/// A certificate naming no win kind wins nothing, so it is compared as `Advantage`.
pub(crate) fn classify_status(row: &ComboRow, outcome: Option<LoopCertificate>) -> RowStatus {
    // CR 733.2a: an offer of one repetition states no unbounded axis, so its row is judged by the
    // axes that repetition moves.
    let outcome = outcome.map(|mut cert| {
        if let Some(cycle) = cert.per_cycle.as_ref().filter(|cycle| {
            cert.unbounded.is_empty() && cycle.scope == SignatureScope::OneRepetition
        }) {
            cert.unbounded = cycle.period.delta.unbounded_axes_for(P0);
        }
        cert
    });
    match outcome {
        Some(cert)
            if cert.win_kind.unwrap_or(WinKind::Advantage) == row.win_kind
                && cert
                    .unbounded
                    .iter()
                    .any(|a| family_matches_axis(row.family, a, P0)) =>
        {
            RowStatus::Confirmed {
                unbounded: cert.unbounded,
                win_kind: row.win_kind,
                by: Confirmation::Offered,
            }
        }
        Some(cert) => RowStatus::Failed {
            detail: format!(
                "cert {:?}/{:?} did not match expected {:?}/{:?}",
                cert.win_kind, cert.unbounded, row.win_kind, row.family
            ),
        },
        None => RowStatus::Failed {
            detail: "driver produced no certificate".to_string(),
        },
    }
}

/// Whether a driver's reading agrees with its row's expectation.
pub(crate) fn judge(row: &ComboRow, expect: &Expect, driven: Option<Driven>) -> RowStatus {
    let Some(driven) = driven else {
        return RowStatus::Failed {
            detail: "the driver could not play its cards".to_string(),
        };
    };
    match (expect, driven) {
        (Expect::Offer(expected), Driven::Offered { certificate, count }) if count == *expected => {
            classify_status(row, Some(*certificate))
        }
        // CR 704.5a: a detector-declared win for P0, whose loop takes P1's recorded falling life to
        // 0 or less.
        (
            Expect::DetectorDeclaredEnd { winner: declared },
            Driven::GameOver {
                winner: Some(winner),
                cause: GameEndCause::MandatoryLoop,
                falling,
            },
        ) if *declared == Some(winner)
            && winner == P0
            && row.win_kind == WinKind::LethalDamage
            && falling.contains(&ResourceAxis::Life(P1)) =>
        {
            RowStatus::Confirmed {
                unbounded: falling,
                win_kind: WinKind::LethalDamage,
                by: Confirmation::DetectorDeclaredEnd {
                    winner: Some(winner),
                },
            }
        }
        // CR 104.4b + CR 733.4: the detector declared a loop of mandatory actions a draw.
        (
            Expect::DetectorDeclaredEnd { winner: None },
            Driven::GameOver {
                winner: None,
                cause: GameEndCause::MandatoryLoop,
                falling,
            },
        ) => RowStatus::Confirmed {
            unbounded: falling,
            win_kind: row.win_kind,
            by: Confirmation::DetectorDeclaredEnd { winner: None },
        },
        (Expect::RulesRefusal(expected), Driven::Refused(read)) if read == *expected => {
            RowStatus::Confirmed {
                unbounded: vec![],
                win_kind: row.win_kind,
                by: Confirmation::RulesRefusal,
            }
        }
        (Expect::Deferred(deferral), driven) if deferral.measured_by(&driven) => {
            RowStatus::Deferred {
                deferral: deferral.clone(),
            }
        }
        (
            expect @ (Expect::Offer(_)
            | Expect::DetectorDeclaredEnd { .. }
            | Expect::RulesRefusal(_)
            | Expect::Deferred(_)),
            driven @ (Driven::Offered { .. }
            | Driven::Refused(_)
            | Driven::NoSpanNamed
            | Driven::SpanConfirmed
            | Driven::Resolved
            | Driven::GameOver { .. }),
        ) => RowStatus::Failed {
            detail: format!("read {driven:?}, expected {expect:?}"),
        },
    }
}

/// THE shared entry point both the `#[cfg(test)]` tests and the CLI call: a gated row reports
/// its card; a driven row is judged on its driver's reading.
pub fn drive_row(db: &CardDatabase, idx: usize) -> RowReport {
    let row = &CORPUS[idx];
    let status = match &row.spec {
        RowSpec::Gated(card) => RowStatus::Gated { card },
        RowSpec::Driven { expect, driver } => judge(row, expect, driver(db)),
    };
    RowReport {
        name: row.name,
        expected_family: row.family,
        expected_win_kind: row.win_kind,
        status,
    }
}

// ===========================================================================
// Real-card infrastructure: build combo boards from the actual parsed card-data,
// so a driven loop exercises the cards' real abilities. Every helper is
// parameterized on `db: &CardDatabase` (the test passes the committed fixture,
// the CLI the full export); a missing card returns `None` rather than panicking.
// ===========================================================================

/// Instantiate a real card by name directly onto `player`'s battlefield, with its
/// abilities/triggers/statics parsed from the export. Already-resolved (not
/// summoning-sick), so its activated abilities are usable the same turn. Returns
/// the new object's id, or `None` if the card is absent from the export.
pub(crate) fn install_on_battlefield(
    state: &mut GameState,
    db: &CardDatabase,
    name: &str,
    player: PlayerId,
) -> Option<ObjectId> {
    use crate::game::printed_cards::apply_card_face_to_object;
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;

    let face = db.get_face_by_name(name)?;
    let card_id = CardId(state.next_object_id);
    let id = crate::game::zones::create_object(
        state,
        card_id,
        player,
        name.to_string(),
        Zone::Battlefield,
    );
    let ts = state.next_timestamp();
    {
        let obj = state.objects.get_mut(&id)?;
        apply_card_face_to_object(obj, face);
        // CR 302.6: a pre-existing battlefield permanent is not summoning-sick.
        obj.summoning_sick = false;
        obj.entered_battlefield_turn = Some(state.turn_number.saturating_sub(1));
        obj.timestamp = ts;
    }
    // CR 603.6: index the installed object's triggers so they fire during play.
    crate::game::trigger_index::reindex_object_triggers(state, id);
    Some(id)
}

/// Outcome of installing a combo: the runner plus the installed permanents in the
/// order their card names were given.
pub(crate) struct ComboBoard {
    pub(crate) runner: GameRunner,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) ids: Vec<ObjectId>,
}

/// Build a board with the named permanents installed on P0's battlefield, a large
/// finite mana pool floated (so mana-cost abilities can pay, while a mana-GAIN
/// axis is still measurable — not `unbounded_resources`), and layers settled.
/// `None` if any name is missing from `db`. Auras are installed but NOT
/// auto-attached (each driver attaches them to the correct host).
#[cfg(test)]
pub(crate) fn build_board(db: &CardDatabase, cards: &[&str]) -> Option<ComboBoard> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 40);
    scenario.with_life(P1, 40);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
    }
    let mut ids = Vec::new();
    {
        let state = runner.state_mut();
        for &name in cards {
            ids.push(install_on_battlefield(state, db, name, P0)?);
        }
        float_mana(state, 500);
        settle_layers(state);
    }
    Some(ComboBoard { runner, ids })
}

/// Like [`build_board`], but floats GREEN-ONLY into P0's pool (no WUBRG+C pool).
/// For a green producer whose untap/activation costs are generic ({3} etc.), the
/// generic must be paid from the producer's own color so no per-color axis goes
/// net-negative: a floated colorless pool (CR 106.1/106.4) would be drained by the
/// generic costs and never replenished (these producers can't make colorless),
/// reading as a spurious per-color deficit the detector's `is_progress` rightly
/// rejects. Same trick `build_board_with_vanilla` uses for Selvala.
#[cfg(test)]
pub(crate) fn build_board_green(db: &CardDatabase, cards: &[&str]) -> Option<ComboBoard> {
    let mut board = build_board(db, cards)?;
    {
        let state = board.runner.state_mut();
        // CR 106.4: replace the WUBRG+C pool floated by `build_board` with a
        // green-only pool so the producer's generic costs draw from green.
        state.players[0].mana_pool.clear();
        float_single_color(state, ManaType::Green, 500);
        settle_layers(state);
    }
    Some(board)
}

/// Like [`build_board`], but first places a vanilla `power`/`toughness` creature
/// on P0's battlefield (so a power-scaling mana producer like Selvala reads a high
/// X). The vanilla creature is installed BEFORE the named combo cards, so the
/// combo-card ids are still `ids[0..]` in card order. Returns the board plus the
/// vanilla creature's id appended LAST in `ids`. `None` if any name is missing.
#[cfg(test)]
pub(crate) fn build_board_with_vanilla(
    db: &CardDatabase,
    cards: &[&str],
    power: i32,
    toughness: i32,
) -> Option<ComboBoard> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 40);
    scenario.with_life(P1, 40);
    // CR 208.2: a high-power vanilla so a "greatest power among creatures you
    // control" producer reads a large X (the combo's documented prerequisite).
    let vanilla = scenario.add_vanilla(P0, power, toughness);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
    }
    let mut ids = Vec::new();
    {
        let state = runner.state_mut();
        for &name in cards {
            ids.push(install_on_battlefield(state, db, name, P0)?);
        }
        ids.push(vanilla);
        // Float GREEN only (not a full WUBRG+C pool): Selvala produces green and
        // its untap-chain costs are generic, so paying generic from green keeps
        // every per-color axis ≥ 0. A floated colorless pool would be consumed by
        // the generic costs and never replenished (Selvala can't make colorless),
        // a spurious per-color deficit that the detector rightly rejects.
        float_single_color(state, ManaType::Green, 500);
        settle_layers(state);
    }
    Some(ComboBoard { runner, ids })
}

/// Float `n` mana of a single `color` into P0's pool from a sentinel source.
/// Used by combos whose producer makes a specific color and whose costs are
/// generic, so paying generic from the same color avoids a spurious per-color
/// deficit (the detector's `is_progress` rejects any net-negative color).
#[cfg(test)]
fn float_single_color(state: &mut GameState, color: ManaType, n: usize) {
    for _ in 0..n {
        state.players[0]
            .mana_pool
            .add(crate::types::mana::ManaUnit::new(
                color,
                ObjectId(0),
                false,
                Vec::new(),
            ));
    }
}

/// Float `n` of each WUBRG+C mana into P0's pool from a sentinel source.
#[cfg(test)]
fn float_mana(state: &mut GameState, n: usize) {
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ] {
        for _ in 0..n {
            state.players[0]
                .mana_pool
                .add(crate::types::mana::ManaUnit::new(
                    color,
                    ObjectId(0),
                    false,
                    Vec::new(),
                ));
        }
    }
}

/// CR 613: mark layers dirty and recompute so granted keywords / aura effects /
/// counter-derived P/T apply before the loop is driven.
pub(crate) fn settle_layers(state: &mut GameState) {
    state.layers_dirty.mark_full();
    crate::game::layers::evaluate_layers(state);
}

/// Attach `aura` to `host` (CR 303.4): set both sides of the relationship and
/// re-settle layers so the aura's static/granted effects apply.
#[cfg(test)]
pub(crate) fn attach_aura(state: &mut GameState, aura: ObjectId, host: ObjectId) {
    if let Some(o) = state.objects.get_mut(&aura) {
        o.attached_to = Some(crate::game::game_object::AttachTarget::Object(host));
    }
    if let Some(h) = state.objects.get_mut(&host) {
        if !h.attachments.contains(&aura) {
            h.attachments.push(aura);
        }
    }
    settle_layers(state);
}

/// Index of `source`'s first ability whose effect matches `pred`. Reads the live
/// (post-layer) ability list so a granted ability is found too.
#[cfg(test)]
pub(crate) fn ability_index_where(
    state: &GameState,
    source: ObjectId,
    pred: impl Fn(&crate::types::ability::Effect) -> bool,
) -> Option<usize> {
    state
        .objects
        .get(&source)?
        .abilities
        .iter()
        .position(|a| pred(&a.effect))
}

/// Activate `source`'s ability `index`, then resolve the whole stack to a clean
/// priority window, answering any prompt by choosing `prefer_target` (or the
/// first legal target). Returns `false` if the activation is rejected.
#[cfg(test)]
pub(crate) fn activate_and_resolve(
    probe: &mut LoopProbe,
    source: ObjectId,
    index: usize,
    prefer_target: Option<TargetRef>,
) -> bool {
    if probe
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .is_err()
    {
        return false;
    }
    resolve_to_priority(probe, prefer_target);
    true
}

/// Drive the stack to a clean priority window, auto-answering target / X prompts.
/// Prefers `prefer_target` when it is a currently-legal target; otherwise the
/// first legal target. Bounded so a stuck state can't hang the test.
#[cfg(test)]
pub(crate) fn resolve_to_priority(probe: &mut LoopProbe, prefer_target: Option<TargetRef>) {
    for _ in 0..32 {
        match &probe.runner().state().waiting_for {
            WaitingFor::Priority { .. } if probe.runner().state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                if probe.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
            WaitingFor::TargetSelection { selection, .. }
            | WaitingFor::TriggerTargetSelection { selection, .. } => {
                let legal = &selection.current_legal_targets;
                let pick = prefer_target
                    .clone()
                    .filter(|t| legal.contains(t))
                    .or_else(|| legal.first().cloned());
                let action = match pick {
                    Some(t) => GameAction::ChooseTarget { target: Some(t) },
                    None => GameAction::ChooseTarget { target: None },
                };
                if probe.act(action).is_err() {
                    break;
                }
            }
            WaitingFor::ChooseXValue { .. } => {
                if probe.act(GameAction::ChooseX { value: 1 }).is_err() {
                    break;
                }
            }
            WaitingFor::ChooseManaColor { choice, .. } => {
                use crate::types::game_state::{ManaChoice, ManaChoicePrompt};
                // Answer must MATCH the prompt shape, or the engine rejects it and
                // the state stays stuck (the bug a single-color answer hit for an
                // X-mana `AnyCombination` producer like Selvala). Pick Blue for
                // each unit (Blue pays {U} untap costs; with a large floated pool
                // the exact color is otherwise immaterial).
                let answer = match choice {
                    ManaChoicePrompt::SingleColor { .. } => GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Blue),
                        count: 1,
                    },
                    // An X-mana "any combination" producer wants one color per
                    // produced unit — answer with `count` Greens. Green is chosen
                    // (not Blue) so a green-cost producer like Selvala re-pays its
                    // own {G} from its production and the generic untap-chain costs
                    // draw from the same green surplus, keeping every per-color
                    // axis ≥ 0 (the detector rejects any color that goes
                    // net-negative).
                    ManaChoicePrompt::AnyCombination { count, .. } => GameAction::ChooseManaColor {
                        choice: ManaChoice::Combination(vec![ManaType::Green; *count]),
                        count: 1,
                    },
                    // Filter-land "pick one complete combination": take the first.
                    ManaChoicePrompt::Combination { options } => {
                        let combo = options.first().cloned().unwrap_or_default();
                        GameAction::ChooseManaColor {
                            choice: ManaChoice::Combination(combo),
                            count: 1,
                        }
                    }
                };
                if probe.act(answer).is_err() {
                    break;
                }
            }
            WaitingFor::PayCost { choices, count, .. } => {
                // Choose `count` objects to pay the cost (tap-creatures /
                // sacrifice / exile). Prefer `prefer_target`'s object if it is a
                // legal choice (so a "tap a creature" cost taps the intended one).
                let want = match &prefer_target {
                    Some(TargetRef::Object(o)) if choices.contains(o) => Some(*o),
                    _ => None,
                };
                let mut chosen: Vec<ObjectId> = Vec::new();
                if let Some(o) = want {
                    chosen.push(o);
                }
                for &c in choices {
                    if chosen.len() >= *count {
                        break;
                    }
                    if !chosen.contains(&c) {
                        chosen.push(c);
                    }
                }
                if probe
                    .act(GameAction::SelectCards { cards: chosen })
                    .is_err()
                {
                    break;
                }
            }
            // CR 608.2d: accept a beneficial resolution-time "may" choice (the
            // optional part of a "you may …" ability) so the loop's loop-closing
            // action proceeds — e.g. Sword of the Paruns' "{3}: You may tap or
            // untap equipped creature." Generalizes the optional-effect class.
            WaitingFor::OptionalEffectChoice { .. } => {
                if probe
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .is_err()
                {
                    break;
                }
            }
            WaitingFor::ResolutionOptionalPaymentChoice { costs, .. } => {
                let Some(option) = costs.first() else { break };
                if probe
                    .act(GameAction::ChooseResolutionOptionalPaymentBranch {
                        choice: crate::types::ResolutionOptionalPaymentChoice::Pay {
                            index: option.index,
                        },
                    })
                    .is_err()
                {
                    break;
                }
            }
            // CR 608.2d: a resolution-time "choose one of A or B" (e.g. a "tap or
            // untap" ability, parsed to `Effect::ChooseOneOf`). Pick the branch
            // whose effect is `SetTapState { Untap }`; fall back to the last branch
            // if none match. Generalizes the modal-untap class, not one card.
            WaitingFor::ChooseOneOfBranch { branches, .. } => {
                use crate::types::ability::{Effect, TapStateChange};
                let index = branches
                    .iter()
                    .position(|b| {
                        matches!(
                            *b.effect,
                            Effect::SetTapState {
                                state: TapStateChange::Untap,
                                ..
                            }
                        )
                    })
                    .unwrap_or(branches.len().saturating_sub(1));
                if probe.act(GameAction::ChooseBranch { index }).is_err() {
                    break;
                }
            }
            // CR 701.34a: proliferate — choose EVERY eligible counter-bearer
            // (maximal proliferate). A preserved-`Generic` growth loop (Pentad
            // Prism charge / The One Ring burden) grows all its markers each cycle;
            // selecting the full eligible set is the general, card-agnostic answer.
            WaitingFor::ProliferateChoice { eligible, .. } => {
                let targets = eligible.clone();
                if probe.act(GameAction::SelectTargets { targets }).is_err() {
                    break;
                }
            }
            _ => break,
        }
    }
}

/// Run a combo driver: `step` drives exactly one loop iteration's actions. The
/// harness warms up `WARMUP` cycles, then measures up to `STEADY` steady cycles,
/// returning the first confirmed certificate.
#[cfg(test)]
pub(crate) fn run_combo<S>(board: ComboBoard, mut step: S) -> Option<LoopCertificate>
where
    S: FnMut(&mut LoopProbe),
{
    const WARMUP: usize = 2;
    const STEADY: usize = 3;
    let mut runner = board.runner;
    let mut probe = LoopProbe::new(&mut runner);
    for _ in 0..WARMUP {
        step(&mut probe);
        let _ = probe.iteration_delta();
    }
    for _ in 0..STEADY {
        let start = probe.runner().state().clone();
        // CR 606.3 / CR 704.5a: the loop's controller scopes the consumed-axis and
        // win classification. Every combo scenario is built with the active player
        // (P0) controlling the engine.
        let controller = probe.runner().state().active_player;
        step(&mut probe);
        let delta = probe.iteration_delta();
        let end = probe.runner().state().clone();
        // Activated-ability loops are optional (CR 602.1), so `mandatory = false`.
        if let Some(cert) = detect_loop(&start, &end, &delta, controller, false) {
            return Some(cert);
        }
    }
    None
}

// Effect predicates shared by drivers.
#[cfg(test)]
pub(crate) fn is_mana_effect(e: &crate::types::ability::Effect) -> bool {
    matches!(e, crate::types::ability::Effect::Mana { .. })
}
#[cfg(test)]
pub(crate) fn is_untap_effect(e: &crate::types::ability::Effect) -> bool {
    use crate::types::ability::{Effect, TapStateChange};
    matches!(
        e,
        Effect::SetTapState {
            state: TapStateChange::Untap,
            ..
        }
    )
}
/// An untap effect that untaps the SOURCE itself (`SelfRef`) — e.g. Staff of
/// Domination's "{1}: Untap this artifact".
#[cfg(test)]
fn is_self_untap_effect(e: &crate::types::ability::Effect) -> bool {
    use crate::types::ability::{Effect, TapStateChange, TargetFilter};
    matches!(
        e,
        Effect::SetTapState {
            state: TapStateChange::Untap,
            target: TargetFilter::SelfRef,
            ..
        }
    )
}
/// An untap effect that untaps a *targeted* creature (a non-`SelfRef` filter) —
/// e.g. Staff of Domination's "{3}, {T}: Untap target creature".
#[cfg(test)]
fn is_target_creature_untap_effect(e: &crate::types::ability::Effect) -> bool {
    use crate::types::ability::{Effect, TapStateChange, TargetFilter};
    matches!(
        e,
        Effect::SetTapState {
            state: TapStateChange::Untap,
            target,
            ..
        } if !matches!(target, TargetFilter::SelfRef)
    )
}

/// Install `count` vanilla creatures of `subtype` on P0's battlefield (CR 205.3:
/// the subtype is what a subtype-counting filter matches). Seeded directly onto
/// the post-`build()` board (no enters trigger). Settles layers so the count is
/// live.
#[cfg(test)]
pub(crate) fn seed_subtype_creatures(state: &mut GameState, subtype: &str, count: usize) {
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::CardId;
    use crate::types::zones::Zone;
    for i in 0..count {
        let card_id = CardId(state.next_object_id);
        let id = crate::game::zones::create_object(
            state,
            card_id,
            P0,
            format!("{subtype} {i}"),
            Zone::Battlefield,
        );
        if let Some(o) = state.objects.get_mut(&id) {
            o.card_types.core_types.push(CoreType::Creature);
            o.card_types.subtypes.push(subtype.to_string());
            o.base_card_types = o.card_types.clone();
            o.set_power(Some(1));
            o.set_toughness(Some(1));
            o.set_copiable_base_power(Some(1));
            o.set_copiable_base_toughness(Some(1));
            // CR 302.6: a pre-existing battlefield creature is not summoning-sick.
            o.summoning_sick = false;
        }
    }
    settle_layers(state);
}

// ===========================================================================
// Offline drivers (real cards, real `apply()` pipeline). Each returns the
// `detect_loop` certificate (or `None` if a card/ability is absent), so the
// `#[cfg(test)]` per-combo tests assert against it and the CLI classifies it.
// ===========================================================================

/// HELIOD, SUN-CROWNED + WALKING BALLISTA — the canonical driving combo, driven
/// end-to-end through the real `apply()` pipeline with the cards' actual parsed
/// abilities. The repeating cycle: Ballista removes a +1/+1 counter to deal 1 to
/// the opponent → lifelink gains 1 life → Heliod returns the counter; board
/// identical, +1 damage and +1 life per cycle.
#[cfg(test)]
pub(crate) fn drive_offline_heliod_ballista(db: &CardDatabase) -> Option<LoopCertificate> {
    use crate::types::ability::Effect;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 40); // survive many pings within the window
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
    }

    let ballista = {
        let state = runner.state_mut();
        let _heliod = install_on_battlefield(state, db, "Heliod, Sun-Crowned", P0)?;
        let ballista = install_on_battlefield(state, db, "Walking Ballista", P0)?;
        // Pre-loop setup (one-time, not part of the repeating cycle): Ballista
        // carries +1/+1 counters to remove (the loop refills them), and is granted
        // lifelink (Heliod's {1}{W} ability does this once before the loop).
        {
            let obj = state.objects.get_mut(&ballista)?;
            // Start with 2 counters: removing one to ping leaves Ballista a live
            // 1/1 (not a 0/0 that dies to CR 704.5f before the Heliod trigger can
            // return the counter), and Heliod's trigger refills it to 2.
            obj.counters_mut(Reader::Outside)
                .insert(crate::types::counter::CounterType::Plus1Plus1, 2);
            // Grant lifelink on the BASE keywords so `evaluate_layers` (which
            // rebuilds `keywords` from `base_keywords` + layer effects) preserves
            // it — pushing only onto `keywords` would be wiped by the recompute.
            if !obj
                .base_keywords
                .contains(&crate::types::keywords::Keyword::Lifelink)
            {
                obj.base_keywords
                    .push(crate::types::keywords::Keyword::Lifelink);
                obj.keywords.push(crate::types::keywords::Keyword::Lifelink);
            }
        }
        // CR 613: recompute layers so the granted keyword / counters take effect.
        state.layers_dirty.mark_full();
        crate::game::layers::evaluate_layers(state);
        ballista
    };

    // Find Ballista's "Remove a +1/+1 counter: deal 1 damage to any target"
    // ability index by its deal-damage effect, so a card-data re-parse that
    // reorders abilities does not break the driver.
    let remove_counter_idx = {
        let obj = &runner.state().objects[&ballista];
        obj.abilities
            .iter()
            .position(|a| matches!(*a.effect, Effect::DealDamage { .. }))?
    };

    let mut probe = LoopProbe::new(&mut runner);

    // WARMUP one full cycle to saturate per-turn bookkeeping, then compare two
    // steady-state iterations.
    drive_ballista_ping(&mut probe, ballista, remove_counter_idx);
    let _ = probe.iteration_delta();

    let cycle_start = probe.runner().state().clone();
    drive_ballista_ping(&mut probe, ballista, remove_counter_idx);
    let delta = probe.iteration_delta();
    let cycle_end = probe.runner().state().clone();

    detect_loop(&cycle_start, &cycle_end, &delta, P0, false)
}

/// Drive one Walking Ballista "remove a +1/+1 counter: deal 1 to any target"
/// activation at the opponent, then resolve everything on the stack (the ping AND
/// the Heliod lifegain trigger that returns the counter).
#[cfg(test)]
fn drive_ballista_ping(probe: &mut LoopProbe, ballista: ObjectId, ability_index: usize) {
    let activated = probe
        .act(GameAction::ActivateAbility {
            source_id: ballista,
            ability_index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Ballista remove-counter ability");
    // The ability targets "any target"; choose the opponent.
    if matches!(activated.waiting_for, WaitingFor::TargetSelection { .. }) {
        probe
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target opponent with Ballista");
    }
    // CR 608: resolve the ping, then the Heliod lifegain trigger (which itself
    // targets a creature you control). Pass priority / select trigger targets
    // until the stack empties.
    for _ in 0..16 {
        if probe.runner().state().stack.is_empty()
            && matches!(
                probe.runner().state().waiting_for,
                WaitingFor::Priority { .. }
            )
        {
            break;
        }
        match &probe.runner().state().waiting_for {
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                // Heliod's counter-return trigger: target Ballista (a creature you
                // control), so the board returns identical.
                if probe
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(ballista)],
                    })
                    .is_err()
                {
                    break;
                }
            }
            _ => {
                if probe.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
        }
    }
}

/// #4 DEVOTED DRUID + VIZIER OF REMEDIES — infinite green mana. Untap Druid (free
/// under Vizier's -1/-1 replacement), tap for {G}; board identical, +1 {G}/cycle.
#[cfg(test)]
pub(crate) fn drive_offline_devoted_vizier(db: &CardDatabase) -> Option<LoopCertificate> {
    let board = build_board(db, &["Devoted Druid", "Vizier of Remedies"])?;
    let druid = board.ids[0];
    let untap_idx = ability_index_where(board.runner.state(), druid, is_untap_effect)?;
    run_combo(board, |probe| {
        activate_and_resolve(probe, druid, untap_idx, None);
        if let Some(tap_idx) = ability_index_where(probe.runner().state(), druid, is_mana_effect) {
            activate_and_resolve(probe, druid, tap_idx, None);
        }
    })
}

/// #2 GRIM MONOLITH + POWER ARTIFACT — infinite colorless mana. Power Artifact
/// reduces Grim's {4} untap to {2}; tap for {C}{C}{C} (+3), untap for {2} (−2) →
/// net +1/cycle, board identical.
#[cfg(test)]
pub(crate) fn drive_offline_grim_power(db: &CardDatabase) -> Option<LoopCertificate> {
    let mut board = build_board(db, &["Grim Monolith", "Power Artifact"])?;
    let grim = board.ids[0];
    let power_artifact = board.ids[1];
    attach_aura(board.runner.state_mut(), power_artifact, grim);
    let untap_idx = ability_index_where(board.runner.state(), grim, is_untap_effect)?;
    run_combo(board, |probe| {
        activate_and_resolve(probe, grim, untap_idx, None);
        if let Some(tap_idx) = ability_index_where(probe.runner().state(), grim, is_mana_effect) {
            activate_and_resolve(probe, grim, tap_idx, None);
        }
    })
}

/// BASALT MONOLITH + RINGS OF BRIGHTHEARTH — infinite colorless mana. Basalt Monolith ("{T}:
/// Add {C}{C}{C}." / "{3}: Untap this artifact.") taps for {C}{C}{C}, then activates its untap;
/// Rings of Brighthearth ("Whenever you activate an ability, if it isn't a mana ability, you may
/// pay {2}. If you do, copy that ability. You may choose new targets for the copy.") copies it
/// (CR 707.10). The copy resolves first and untaps Monolith, which taps again while the original
/// waits on the stack (CR 605.3a: a mana ability is activated whenever its controller has
/// priority), and the original then untaps it once more. A steady cycle starts and ends with
/// Monolith tapped: two taps for {C}x6 in, {3} + {2} out, +{C} net.
#[cfg(test)]
pub(crate) fn drive_offline_basalt_rings(db: &CardDatabase) -> Option<LoopCertificate> {
    drive_basalt_rings(db, true)
}

/// [`drive_offline_basalt_rings`] answering Rings' "you may pay {2}" with `copy`. Declining
/// leaves one tap per {3} untap, so no loop stands.
#[cfg(test)]
pub(crate) fn drive_basalt_rings(db: &CardDatabase, copy: bool) -> Option<LoopCertificate> {
    let (board, cycle) = basalt_rings_board(db)?;
    run_combo(board, |probe| {
        let _ = cycle.run(probe, copy);
    })
}

/// The Basalt Monolith + Rings of Brighthearth board and the cycle that drives it.
#[cfg(test)]
pub(crate) fn basalt_rings_board(db: &CardDatabase) -> Option<(ComboBoard, BasaltRingsCycle)> {
    let board = build_board(db, &["Basalt Monolith", "Rings of Brighthearth"])?;
    let monolith = board.ids[0];
    let untap_idx = ability_index_where(board.runner.state(), monolith, is_untap_effect)?;
    let tap_idx = ability_index_where(board.runner.state(), monolith, is_mana_effect)?;
    Some((
        board,
        BasaltRingsCycle {
            monolith,
            untap_idx,
            tap_idx,
        },
    ))
}

/// One Basalt Monolith + Rings of Brighthearth cycle: tap Monolith if it is untapped, activate
/// its untap, answer Rings' "you may pay {2}", and tap Monolith whenever it is untapped while P0
/// holds priority, until the stack is empty.
#[cfg(test)]
pub(crate) struct BasaltRingsCycle {
    pub(crate) monolith: ObjectId,
    untap_idx: usize,
    tap_idx: usize,
}

#[cfg(test)]
impl BasaltRingsCycle {
    /// Drives one cycle, answering Rings' prompt with `copy`. `Some(answered)` when the cycle
    /// reached an empty-stack priority window, `answered` saying whether Rings' prompt came;
    /// `None` when an action was refused or an unexpected prompt appeared.
    pub(crate) fn run(&self, probe: &mut LoopProbe, copy: bool) -> Option<bool> {
        let tapped = |probe: &LoopProbe| {
            probe
                .runner()
                .state()
                .objects
                .get(&self.monolith)
                .is_some_and(|object| object.tapped)
        };
        let activate = |probe: &mut LoopProbe, ability_index: usize| {
            probe
                .act(GameAction::ActivateAbility {
                    source_id: self.monolith,
                    ability_index,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                })
                .ok()
        };
        if !tapped(probe) {
            activate(probe, self.tap_idx)?;
        }
        activate(probe, self.untap_idx)?;
        let mut answered = false;
        for _ in 0..32 {
            let state = probe.runner().state();
            let action = match &state.waiting_for {
                // CR 605.3a: tap the untapped Monolith for mana whenever P0 holds priority,
                // including between the copy and the original untap resolving.
                WaitingFor::Priority { .. } if !tapped(probe) => {
                    activate(probe, self.tap_idx)?;
                    continue;
                }
                WaitingFor::Priority { .. } if state.stack.is_empty() => return Some(answered),
                WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                    GameAction::PassPriority
                }
                // Rings' "you may pay {2}": accepting copies the untap.
                WaitingFor::OptionalEffectChoice { .. } => {
                    answered = true;
                    GameAction::DecideOptionalEffect { accept: copy }
                }
                WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
                _ => return None,
            };
            probe.act(action).ok()?;
        }
        None
    }
}

/// #47 SPIKE FEEDER + ARCHANGEL OF THUNE — infinite +1/+1 counters + life. Spike
/// removes a counter to gain 2 life; Archangel returns a counter to each creature.
/// Board identical modulo counters; unbounded axes are counters + life.
#[cfg(test)]
pub(crate) fn drive_offline_spike_archangel(db: &CardDatabase) -> Option<LoopCertificate> {
    let mut board = build_board(db, &["Spike Feeder", "Archangel of Thune"])?;
    let spike = board.ids[0];
    {
        // CR 122: Spike Feeder "enters with two +1/+1 counters" — seed them (the
        // as-enters replacement does not run for a directly-installed permanent).
        let state = board.runner.state_mut();
        if let Some(o) = state.objects.get_mut(&spike) {
            o.counters_mut(Reader::Outside)
                .insert(crate::types::counter::CounterType::Plus1Plus1, 2);
        }
        settle_layers(state);
    }
    let gain_idx = ability_index_where(board.runner.state(), spike, |e| {
        matches!(e, crate::types::ability::Effect::GainLife { .. })
    })?;
    run_combo(board, |probe| {
        activate_and_resolve(probe, spike, gain_idx, None);
    })
}

/// #7 BLOOM TENDER + FREED FROM THE REAL — infinite mana. Freed grants "{U}: untap
/// enchanted creature"; Bloom Tender taps for green+blue (2). Tap (+2), untap for
/// {U} (−1) → net +1/cycle.
#[cfg(test)]
pub(crate) fn drive_offline_bloom_freed(db: &CardDatabase) -> Option<LoopCertificate> {
    let mut board = build_board(db, &["Bloom Tender", "Freed from the Real"])?;
    let bloom = board.ids[0];
    let freed = board.ids[1];
    attach_aura(board.runner.state_mut(), freed, bloom);
    let untap_idx = ability_index_where(board.runner.state(), freed, is_untap_effect)?;
    run_combo(board, |probe| {
        if let Some(tap_idx) = ability_index_where(probe.runner().state(), bloom, is_mana_effect) {
            activate_and_resolve(probe, bloom, tap_idx, None);
        }
        activate_and_resolve(probe, freed, untap_idx, Some(TargetRef::Object(bloom)));
    })
}

/// #11 FAEBURROW ELDER + PEMMIN'S AURA — infinite mana. Pemmin's Aura grants
/// "{U}: untap enchanted creature"; Faeburrow taps for one mana of each color
/// among your permanents (≥ 2). Tap (+N), untap for {U} (−1) → net (N−1)/cycle.
#[cfg(test)]
pub(crate) fn drive_offline_faeburrow_pemmin(db: &CardDatabase) -> Option<LoopCertificate> {
    let mut board = build_board(db, &["Faeburrow Elder", "Pemmin's Aura"])?;
    let faeburrow = board.ids[0];
    let pemmin = board.ids[1];
    attach_aura(board.runner.state_mut(), pemmin, faeburrow);
    let pemmin_untap = ability_index_where(board.runner.state(), pemmin, is_untap_effect)?;
    run_combo(board, |probe| {
        if let Some(tap_idx) =
            ability_index_where(probe.runner().state(), faeburrow, is_mana_effect)
        {
            activate_and_resolve(probe, faeburrow, tap_idx, None);
        }
        activate_and_resolve(
            probe,
            pemmin,
            pemmin_untap,
            Some(TargetRef::Object(faeburrow)),
        );
    })
}

/// #11 SELVALA, HEART OF THE WILDS + STAFF OF DOMINATION — infinite mana via a
/// multi-permanent untap chain. Staff's "{3}, {T}: untap target creature" untaps
/// Selvala and "{1}: untap this artifact" untaps the Staff; with a high-power
/// creature present, Selvala's X-mana tap is net mana-positive each cycle.
#[cfg(test)]
pub(crate) fn drive_offline_selvala_staff(db: &CardDatabase) -> Option<LoopCertificate> {
    // 7/7 vanilla ⇒ greatest power = 7 ⇒ Selvala adds 7 mana, net +2/cycle.
    let board = build_board_with_vanilla(
        db,
        &["Selvala, Heart of the Wilds", "Staff of Domination"],
        7,
        7,
    )?;
    let selvala = board.ids[0];
    let staff = board.ids[1];
    let selvala_tap = ability_index_where(board.runner.state(), selvala, is_mana_effect)?;
    let staff_untap_creature =
        ability_index_where(board.runner.state(), staff, is_target_creature_untap_effect)?;
    let staff_untap_self = ability_index_where(board.runner.state(), staff, is_self_untap_effect)?;
    run_combo(board, |probe| {
        // Tap Selvala for X mana, untap her via Staff's targeted untap, then untap
        // the Staff itself so it is ready next cycle.
        activate_and_resolve(probe, selvala, selvala_tap, None);
        activate_and_resolve(
            probe,
            staff,
            staff_untap_creature,
            Some(TargetRef::Object(selvala)),
        );
        activate_and_resolve(probe, staff, staff_untap_self, None);
    })
}

#[cfg(test)]
const KILO_FREED_RELIC: &[&str] = &[
    "Kilo, Apogee Mind",
    "Freed from the Real",
    "Relic of Legends",
];

/// D2 KILO, APOGEE MIND + FREED FROM THE REAL + RELIC OF LEGENDS — infinite
/// proliferate triggers (mana-NEUTRAL). Relic taps Kilo to add 1 mana; Kilo's
/// "becomes tapped → proliferate" fires; Freed untaps Kilo for {U}. Mana nets to
/// zero; +1 proliferate trigger/cycle, board identical.
#[cfg(test)]
pub(crate) fn drive_offline_kilo_freed_relic(db: &CardDatabase) -> Option<LoopCertificate> {
    let mut board = build_board(db, KILO_FREED_RELIC)?;
    attach_aura(board.runner.state_mut(), board.ids[1], board.ids[0]);
    run_kilo_freed_relic(board)
}

/// The Kilo/Freed/Relic cycle over its board once Freed enchants Kilo.
#[cfg(test)]
fn run_kilo_freed_relic(board: ComboBoard) -> Option<LoopCertificate> {
    let kilo = board.ids[0];
    let freed = board.ids[1];
    let relic = board.ids[2];
    // Relic's "tap a creature: add mana" ability (the one that taps Kilo) — found
    // by its `TapCreatures` cost (Relic has two mana abilities; the tap-self one
    // would not fire Kilo's trigger).
    let relic_tap_creature = board.runner.state().objects[&relic]
        .abilities
        .iter()
        .position(|a| {
            matches!(
                a.cost,
                Some(crate::types::ability::AbilityCost::TapCreatures { .. })
            )
        })?;
    let freed_untap = ability_index_where(board.runner.state(), freed, is_untap_effect)?;
    run_combo(board, |probe| {
        // Tap Kilo via Relic's tap-a-creature cost (fires Kilo's trigger), resolve,
        // then untap Kilo via Freed.
        activate_and_resolve(
            probe,
            relic,
            relic_tap_creature,
            Some(TargetRef::Object(kilo)),
        );
        activate_and_resolve(probe, freed, freed_untap, Some(TargetRef::Object(kilo)));
    })
}

/// The Kilo/Freed/Relic engine with Scheming Aspirant ("Whenever you proliferate, each opponent
/// loses 2 life and you gain 2 life.") for P0, P1 starting at `life` with `poison` counters:
/// each cycle costs P1 2 life and, from one poison counter on, adds one (CR 701.34a).
#[cfg(test)]
pub(crate) fn drive_offline_kilo_freed_relic_aspirant(
    db: &CardDatabase,
    life: i32,
    poison: u32,
) -> Option<LoopCertificate> {
    let mut board = build_board(db, KILO_FREED_RELIC)?;
    attach_aura(board.runner.state_mut(), board.ids[1], board.ids[0]);
    let state = board.runner.state_mut();
    install_on_battlefield(state, db, "Scheming Aspirant", P0)?;
    let victim = state.players.iter_mut().find(|p| p.id == P1)?;
    victim.life = life;
    victim.poison_counters = poison;
    settle_layers(state);
    run_kilo_freed_relic(board)
}

/// PR-7 acceptance — PENTAD PRISM under the KILO + FREED + RELIC proliferate engine.
/// The same mana-neutral proliferate loop as [`drive_offline_kilo_freed_relic`], but
/// with a real Pentad Prism seeded with one charge counter on the board. Each cycle's
/// proliferate (CR 701.34a) drives the preserved-`Generic` charge counter (CR 122.1)
/// strictly upward by one; the board is otherwise identical, so the cycle is certified
/// via `loop_states_cover_modulo_counter_growth` (the constant-depth equality path
/// fails on the growing charge). Certificate classifies `WinKind::Advantage`
/// (CR 104.4b optional loop), naming the counter axis `Counter(Other, Other)`.
#[cfg(test)]
pub(crate) fn drive_offline_pentad_prism(db: &CardDatabase) -> Option<LoopCertificate> {
    drive_offline_pentad_prism_seeded(db, 1)
}

/// Seeded core of [`drive_offline_pentad_prism`]. `seed_charge` is the number of charge
/// counters directly placed on the installed Pentad Prism (Sunburst, CR 702.44a, only
/// runs as an enters replacement for a CAST spell, so a directly-installed Pentad enters
/// with zero). `seed_charge == 0` is the dead-loop CONTROL: proliferate finds no eligible
/// counter to grow, so the cycle degrades to the pure Kilo proliferate loop (board
/// identical, cert carries the proliferate trigger axis but NO counter axis).
#[cfg(test)]
pub(crate) fn drive_offline_pentad_prism_seeded(
    db: &CardDatabase,
    seed_charge: u32,
) -> Option<LoopCertificate> {
    let mut board = build_board(db, KILO_FREED_RELIC)?;
    let kilo = board.ids[0];
    let freed = board.ids[1];
    let relic = board.ids[2];
    attach_aura(board.runner.state_mut(), freed, kilo);
    let pentad = install_on_battlefield(board.runner.state_mut(), db, "Pentad Prism", P0)?;
    {
        let state = board.runner.state_mut();
        if seed_charge > 0 {
            if let Some(o) = state.objects.get_mut(&pentad) {
                o.counters_mut(Reader::Outside).insert(
                    crate::types::counter::CounterType::Generic("charge".to_string()),
                    seed_charge,
                );
            }
        }
        settle_layers(state);
    }
    let relic_tap_creature = board.runner.state().objects[&relic]
        .abilities
        .iter()
        .position(|a| {
            matches!(
                a.cost,
                Some(crate::types::ability::AbilityCost::TapCreatures { .. })
            )
        })?;
    let freed_untap = ability_index_where(board.runner.state(), freed, is_untap_effect)?;
    run_combo(board, |probe| {
        // Tap Kilo via Relic's tap-a-creature cost (fires Kilo's proliferate trigger,
        // which grows Pentad's charge), resolve, then untap Kilo via Freed.
        activate_and_resolve(
            probe,
            relic,
            relic_tap_creature,
            Some(TargetRef::Object(kilo)),
        );
        activate_and_resolve(probe, freed, freed_untap, Some(TargetRef::Object(kilo)));
    })
}

/// PR-7 54th — WALKING BALLISTA under the KILO + FREED + RELIC proliferate engine
/// (mana-neutral). The 52nd/53rd/54th trilogy on one engine: 52nd poison, 53rd mana,
/// 54th DAMAGE. Each cycle: Relic taps Kilo → Kilo's "becomes tapped: proliferate"
/// grows Ballista's monotone +1/+1 counter (CR 701.34a / CR 122.1a); Freed untaps
/// Kilo for {U} (mana net 0); Ballista removes a +1/+1 counter to deal 1 to the
/// opponent (CR 120.3a). Proliferate runs BEFORE the ping so the count is ≥ seed at
/// every intra-cycle frame (seed 1 → 2 → 1), keeping Ballista a live ≥1/1 (never a
/// 0/0 that would die to CR 704.5f). Board identical modulo the monotone +1/+1
/// (projected out by `resource::project_object_for_loop`), +1 damage/cycle ⇒ `detect_loop` certifies
/// `WinKind::LethalDamage`, naming `DamageDealt(P1)`.
///
/// `seed_counters == 0` is the X=0 dead-loop CONTROL: Ballista enters a 0/0 with no
/// counter to remove, dies to the SBA (CR 704.5f) during the first activation, so the
/// ping activation is rejected (`activate_and_resolve` returns `false`, a graceful
/// no-op — NOT `drive_ballista_ping`, which `.expect()`s and would panic here) and the
/// cycle degrades to the pure Kilo/Freed/Relic proliferate loop: a `Some` cert with
/// `WinKind::Advantage` and NO damage axis. Standalone (no `CORPUS` row) —
/// mirrors `drive_offline_pentad_prism_seeded`; the Damage/`LethalDamage` family
/// is already the corpus's row 0 (Heliod+Ballista), so no new row is warranted.
///
/// `victim` is the ping's target; `equipment` names a card installed for P0 and attached to
/// Ballista.
#[cfg(test)]
pub(crate) fn drive_offline_kilo_freed_relic_ballista(
    db: &CardDatabase,
    seed_counters: u32,
    victim: PlayerId,
    equipment: Option<&str>,
) -> Option<LoopCertificate> {
    use crate::types::ability::{AbilityCost, Effect};

    let mut board = build_board(db, KILO_FREED_RELIC)?;
    let kilo = board.ids[0];
    let freed = board.ids[1];
    let relic = board.ids[2];
    attach_aura(board.runner.state_mut(), freed, kilo);
    let ballista = install_on_battlefield(board.runner.state_mut(), db, "Walking Ballista", P0)?;
    {
        let state = board.runner.state_mut();
        if seed_counters > 0 {
            if let Some(o) = state.objects.get_mut(&ballista) {
                // CR 122.1a: +1/+1 counters (the X counters a cast Ballista enters with)
                // set its P/T; seeded directly since a directly-installed permanent runs
                // no enters replacement.
                o.counters_mut(Reader::Outside).insert(
                    crate::types::counter::CounterType::Plus1Plus1,
                    seed_counters,
                );
            }
        }
        if let Some(name) = equipment {
            let equipment = install_on_battlefield(state, db, name, P0)?;
            attach_aura(state, equipment, ballista);
        }
        settle_layers(state);
    }
    // Relic's "tap a creature: add mana" ability (the one that taps Kilo, firing its
    // proliferate trigger) — found by its `TapCreatures` cost, not a literal index.
    let relic_tap_creature = board.runner.state().objects[&relic]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::TapCreatures { .. })))?;
    let freed_untap = ability_index_where(board.runner.state(), freed, is_untap_effect)?;
    // Ballista's "Remove a +1/+1 counter: deal 1 to any target" ability, found by its
    // deal-damage effect (a card-data re-parse that reorders abilities won't break it).
    let ballista_ping = ability_index_where(board.runner.state(), ballista, |e| {
        matches!(e, Effect::DealDamage { .. })
    })?;
    run_combo(board, |probe| {
        // Tap Kilo via Relic (fires Kilo's proliferate trigger → grows Ballista +1),
        // untap Kilo via Freed, then remove a +1/+1 counter to ping the opponent.
        // The ping uses `activate_and_resolve` (bool-returning, `ChooseTarget`-shape
        // target answer): at seed 0 the dead Ballista's activation is rejected and this
        // degrades to the pure proliferate loop instead of panicking.
        activate_and_resolve(
            probe,
            relic,
            relic_tap_creature,
            Some(TargetRef::Object(kilo)),
        );
        activate_and_resolve(probe, freed, freed_untap, Some(TargetRef::Object(kilo)));
        activate_and_resolve(
            probe,
            ballista,
            ballista_ping,
            Some(TargetRef::Player(victim)),
        );
    })
}

/// PR-7 "One-Ring" — THE ONE RING under the KILO + FREED + RELIC proliferate
/// engine (mana-neutral). Structural twin of `drive_offline_pentad_prism_seeded`:
/// a REAL The One Ring (installed on the OPPONENT P1) is a passive proliferate
/// target. Each cycle Relic taps Kilo → Kilo's "becomes tapped: proliferate"
/// (CR 701.34a) grows the preserved `Generic("burden")` counter by one; Freed
/// untaps Kilo for {U} (mana net 0). The board is otherwise identical, so the
/// constant-depth `loop_states_equal_modulo_resources` FAILS on the growing
/// burden and certification rides `loop_states_cover_modulo_counter_growth`.
/// Certificate: `WinKind::Advantage` (CR 104.4b: an optional loop is not a draw;
/// the burden is an eventual-payoff engine, not a direct win — loop_check.rs),
/// naming `Counter(Other, Other)` (colorless artifact ⇒ ObjectClass::Other;
/// Generic burden ⇒ CounterClass::Other; the axis carries no PlayerId, so P1
/// ownership does not change it — resource.rs).
///
/// `seed_burden == 0` is the dead-loop CONTROL: no burden for proliferate to grow,
/// so the cycle degrades to the pure Kilo/Freed/Relic proliferate loop — cert still
/// `Some(Advantage)` (board identical, equality path) but names NO counter axis.
/// Standalone (no `CORPUS` row); no new row is warranted.
#[cfg(test)]
pub(crate) fn drive_offline_kilo_freed_relic_one_ring(
    db: &CardDatabase,
    seed_burden: u32,
) -> Option<LoopCertificate> {
    use crate::types::ability::AbilityCost;

    let mut board = build_board(db, KILO_FREED_RELIC)?; // Kilo/Freed/Relic on P0
    let kilo = board.ids[0];
    let freed = board.ids[1];
    let relic = board.ids[2];
    attach_aura(board.runner.state_mut(), freed, kilo);
    // The One Ring on the OPPONENT P1's battlefield (passive proliferate target).
    let ring = install_on_battlefield(board.runner.state_mut(), db, "The One Ring", P1)?;
    {
        let state = board.runner.state_mut();
        if seed_burden > 0 {
            if let Some(o) = state.objects.get_mut(&ring) {
                // CR 122.1: burden is a Generic counter; seeded directly (a
                // directly-installed permanent runs no enters replacement) — the
                // established Pentad/Ballista driver idiom.
                o.counters_mut(Reader::Outside).insert(
                    crate::types::counter::CounterType::Generic("burden".to_string()),
                    seed_burden,
                );
            }
        }
        settle_layers(state);
    }
    let relic_tap_creature = board.runner.state().objects[&relic]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::TapCreatures { .. })))?;
    let freed_untap = ability_index_where(board.runner.state(), freed, is_untap_effect)?;
    run_combo(board, |probe| {
        // Identical 2-step cycle to the Pentad driver; the Ring accrues burden
        // passively from Kilo's proliferate (no active step on the Ring).
        activate_and_resolve(
            probe,
            relic,
            relic_tap_creature,
            Some(TargetRef::Object(kilo)),
        );
        activate_and_resolve(probe, freed, freed_untap, Some(TargetRef::Object(kilo)));
    })
}

/// #10 PRIEST OF TITANIA + UMBRAL MANTLE — infinite green mana. Priest taps for
/// {G} per Elf; Umbral Mantle's "{3}, {Q}" pump untaps Priest. With ≥4 Elves one
/// cycle is net mana-positive after the {3} untap cost (paid from green).
#[cfg(test)]
pub(crate) fn drive_offline_priest_umbral(db: &CardDatabase) -> Option<LoopCertificate> {
    use crate::types::ability::Effect;
    let mut board = build_board_green(db, &["Priest of Titania", "Umbral Mantle"])?;
    let priest = board.ids[0];
    let umbral = board.ids[1];
    // 4 seeded Elves + Priest (itself an Elf) ⇒ Priest taps for 5 green; net +2 a
    // cycle after the {3} untap cost.
    seed_subtype_creatures(board.runner.state_mut(), "Elf", 4);
    attach_aura(board.runner.state_mut(), umbral, priest);
    let untap_idx = ability_index_where(board.runner.state(), priest, |e| {
        matches!(e, Effect::Pump { .. })
    })?;
    run_combo(board, |probe| {
        if let Some(tap_idx) = ability_index_where(probe.runner().state(), priest, is_mana_effect) {
            activate_and_resolve(probe, priest, tap_idx, None);
        }
        // Umbral's {3},{Q} ability: the {Q} cost untaps Priest for the next tap.
        activate_and_resolve(probe, priest, untap_idx, None);
    })
}

/// #14 MARWYN, THE NURTURER + SWORD OF THE PARUNS — infinite green mana. Marwyn
/// taps for {G} equal to her power; Sword's "{3}: You may tap or untap equipped
/// creature" untaps her (auto-answered "may" + untap branch). With enough counters
/// that her power exceeds {3}, one cycle is net mana-positive.
#[cfg(test)]
pub(crate) fn drive_offline_marwyn_sword(db: &CardDatabase) -> Option<LoopCertificate> {
    use crate::types::ability::Effect;
    let mut board = build_board_green(db, &["Marwyn, the Nurturer", "Sword of the Paruns"])?;
    let marwyn = board.ids[0];
    let sword = board.ids[1];
    // CR 122: Marwyn's base power is 1; seed 6 +1/+1 counters (power 7) so a cycle
    // nets +4 green after the {3} untap cost. The "another Elf enters" trigger does
    // not fire for directly-installed permanents, so seed the counters directly.
    {
        let state = board.runner.state_mut();
        if let Some(o) = state.objects.get_mut(&marwyn) {
            o.counters_mut(Reader::Outside)
                .insert(crate::types::counter::CounterType::Plus1Plus1, 6);
        }
        settle_layers(state);
    }
    attach_aura(board.runner.state_mut(), sword, marwyn);
    let sword_modal = ability_index_where(board.runner.state(), sword, |e| {
        matches!(e, Effect::TargetOnly { .. })
    })?;
    run_combo(board, |probe| {
        if let Some(tap_idx) = ability_index_where(probe.runner().state(), marwyn, is_mana_effect) {
            activate_and_resolve(probe, marwyn, tap_idx, None);
        }
        // Sword's {3} modal: accept the "you may" + choose the untap branch
        // (auto-answered), targeting Marwyn (the equipped creature) so she readies.
        activate_and_resolve(probe, sword, sword_modal, Some(TargetRef::Object(marwyn)));
    })
}

// ===========================================================================
// Live drain-cascade drivers. These drive the REAL per-beat `apply(PassPriority)`
// reducer (not the offline `detect_loop` harness) so the reconcile-seam loop
// outcomes are exercised end-to-end.
// ===========================================================================

/// Build an N-player board with the named permanents installed on P0, each opponent
/// `PlayerId(i + 1)` set to `opponent_lives[i]`, the controller P0 at `controller_life`,
/// and the active player P0 at a clean `PreCombatMain` priority window with the live
/// detector opted ON. Generalizes [`build_drain_board`] to the multiplayer tables the
/// combo-detector must stay safe on (CR 104.2a last-standing, CR 104.4b mandatory
/// draw). `None` if any name is missing, or if `opponent_lives.len() + 1 != num_players`.
pub(crate) fn build_drain_board_n(
    db: &CardDatabase,
    cards: &[&str],
    num_players: u8,
    opponent_lives: &[i32],
    controller_life: i32,
) -> Option<ComboBoard> {
    if cards.iter().any(|c| db.get_face_by_name(c).is_none()) {
        return None;
    }
    if opponent_lives.len() + 1 != num_players as usize {
        return None;
    }
    let mut scenario = GameScenario::new_n_player(num_players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, controller_life);
    for (i, &life) in opponent_lives.iter().enumerate() {
        scenario.with_life(PlayerId(i as u8 + 1), life);
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        // CR 733.2a: this harness exercises the live combo-detector, so it opts the
        // (default-OFF) detector ON. Without this the reconcile-seam shortcut is gated off
        // and no drain cascade would be shortcut to its GameOver — see `GameState::loop_detection`.
        state.loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    }
    let mut ids = Vec::new();
    {
        let state = runner.state_mut();
        for &name in cards {
            ids.push(install_on_battlefield(state, db, name, P0)?);
        }
        settle_layers(state);
    }
    Some(ComboBoard { runner, ids })
}

/// Build a 2-player board with the named permanents installed on P0, P1 set to a
/// high life total `victim_life` (so a natural CR 704.5a death cannot be the cause
/// of any early `GameOver`), and the active player P0 at a clean `PreCombatMain`
/// priority window. No mana is floated (the drain cascade is trigger-driven).
/// Returns `None` if any name is missing. Thin 2-player wrapper over
/// [`build_drain_board_n`] (P0 at 40 life, the sole opponent at `victim_life`).
pub(crate) fn build_drain_board(
    db: &CardDatabase,
    cards: &[&str],
    victim_life: i32,
) -> Option<ComboBoard> {
    build_drain_board_n(db, cards, 2, &[victim_life], 40)
}

/// Seed a drain cascade by gaining P0 1 life through the real life-gain pipeline
/// and placing the resulting "whenever you gain life" trigger on the stack via the
/// production trigger chokepoint (`process_triggers`). Leaves the board at a
/// priority window with exactly one trigger on the stack. Returns the stack length.
pub(crate) fn seed_lifegain_cascade(board: &mut ComboBoard) -> usize {
    let state = board.runner.state_mut();
    let mut events = Vec::new();
    // CR 119.3: gain P0 1 life — fires the "whenever you gain life" trigger.
    let _ = crate::game::effects::life::apply_life_gain(state, P0, 1, &mut events);
    // CR 603.3: put the triggered ability on the stack as a player would receive
    // priority — the production placement path.
    crate::game::triggers::process_triggers(state, &events);
    // Reset to a clean active-player priority window (the seed is pre-loop setup).
    state.priority_player = state.active_player;
    state.set_waiting_for(WaitingFor::Priority {
        player: state.active_player,
    });
    state.stack.len()
}

/// One observation of the live per-beat drive. Fields beyond `beat`/`wf` are read
/// only by the `#[cfg(test)]` live-regression assertions; under the feature-only
/// build (the CLI) the driver reads just `beat`/`wf`, so silence the dead-field
/// lint there rather than dropping the diagnostics the tests rely on.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug)]
pub(crate) struct BeatTrace {
    pub(crate) beat: usize,
    pub(crate) wf: WaitingFor,
    pub(crate) stack_len: usize,
    /// Life total of every seat (index = `PlayerId`), snapshotted this beat. A `Vec`
    /// (not `p0_life`/`p1_life`) so the multiplayer regressions read 3- and 4-player
    /// tables without assuming a fixed count.
    pub(crate) lives: Vec<i32>,
}

impl BeatTrace {
    /// Lowest life among the opponents (every seat except the controller P0). Lets the
    /// multiplayer drain regressions assert "an opponent is draining toward 0" without
    /// hard-coding which seat or how many. `i32::MAX` if there are no opponents.
    #[cfg(test)]
    pub(crate) fn min_opponent_life(&self) -> i32 {
        self.lives.iter().skip(1).copied().min().unwrap_or(i32::MAX)
    }
}

/// Drive `runner.act(PassPriority)` up to `max_beats` times, recording one
/// [`BeatTrace`] per beat. Stops early on `GameOver`. Returns the trace.
pub(crate) fn drive_pass_priority(board: &mut ComboBoard, max_beats: usize) -> Vec<BeatTrace> {
    let mut trace = Vec::new();
    for beat in 1..=max_beats {
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            break;
        }
        if board.runner.act(GameAction::PassPriority).is_err() {
            break;
        }
        let s = board.runner.state();
        trace.push(BeatTrace {
            beat,
            wf: s.waiting_for.clone(),
            stack_len: s.stack.len(),
            lives: s.players.iter().map(|p| p.life).collect(),
        });
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            break;
        }
    }
    trace
}

/// Like [`drive_pass_priority`], but responds to a mandatory `WaitingFor::OrderTriggers`
/// window with the identity `OrderTriggers` order instead of erroring (CR 603.3b — a
/// mandatory simultaneous-trigger group never declines a trigger, so any legal
/// permutation is sound); every other window still gets `PassPriority`. Records the same
/// post-action [`BeatTrace`] per beat — the `OrderTriggers` window surfaces as the
/// post-state of the beat that produced it (so `trace` reveals it) and terminal
/// `GameOver` is recorded like `drive_pass_priority`, so [`first_gameover_beat`] works.
/// `drive_pass_priority` errors out at an `OrderTriggers` window, so a self-refilling
/// MULTI-trigger loop needs this driver instead.
#[cfg(test)]
pub(crate) fn drive_with_trigger_ordering(
    board: &mut ComboBoard,
    max_beats: usize,
) -> Vec<BeatTrace> {
    let mut trace = Vec::new();
    for beat in 1..=max_beats {
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            break;
        }
        // Respond to the CURRENT window: identity ordering at an OrderTriggers prompt,
        // else pass. The owned `order` vec ends the state borrow before `act`.
        let action = match &board.runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            _ => GameAction::PassPriority,
        };
        if board.runner.act(action).is_err() {
            break;
        }
        let s = board.runner.state();
        trace.push(BeatTrace {
            beat,
            wf: s.waiting_for.clone(),
            stack_len: s.stack.len(),
            lives: s.players.iter().map(|p| p.life).collect(),
        });
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::GameOver { .. }
        ) {
            break;
        }
    }
    trace
}

/// Index of the first beat whose `waiting_for` is `GameOver { winner: Some(w) }`,
/// or `None` if no early win occurred within the driven window.
pub(crate) fn first_gameover_beat(trace: &[BeatTrace]) -> Option<(usize, PlayerId)> {
    trace.iter().find_map(|t| match t.wf {
        WaitingFor::GameOver {
            winner: Some(winner),
        } => Some((t.beat, winner)),
        _ => None,
    })
}

/// What a driver's board gets before the driver plays it: the step the board starts at, cards
/// placed after the libraries, and public actions played before the driver's first.
#[derive(Clone, Copy)]
struct Opening {
    start: Phase,
    board: fn(&CardDatabase, &mut GameScenario) -> Option<()>,
    play: fn(&mut GameRunner),
}

/// Each driver's own board, from P0's precombat main.
const MAIN: Opening = Opening {
    start: Phase::PreCombatMain,
    board: no_board,
    play: no_play,
};

/// CR 503.1: the driver's board from P0's upkeep, where P0 has priority.
const UPKEEP: Opening = Opening {
    start: Phase::Upkeep,
    board: no_board,
    play: no_play,
};

/// The driver's board after P0 has skipped its next two turns through Chronosavant.
const CHRONOSAVANT_TWICE: Opening = Opening {
    start: Phase::PreCombatMain,
    board: chronosavant_board,
    play: chronosavant_twice,
};

fn no_board(_: &CardDatabase, _: &mut GameScenario) -> Option<()> {
    Some(())
}

fn no_play(_: &mut GameRunner) {}

/// Chronosavant in P0's graveyard and four Plains to pay its {1}{W} twice.
fn chronosavant_board(db: &CardDatabase, sc: &mut GameScenario) -> Option<()> {
    put(sc, db, P0, "Chronosavant", Zone::Graveyard)?;
    put_n(sc, db, P0, "Plains", Zone::Battlefield, 4)
}

/// CR 117.3c + CR 614.10a: Chronosavant's "{1}{W}: Return this card from your graveyard to the
/// battlefield tapped. You skip your next turn." activated twice while P0 keeps priority; the
/// first resolution returns it and skips P0's next turn, the second skips the one after.
fn chronosavant_twice(runner: &mut GameRunner) {
    for _ in 0..2 {
        let state = runner.state();
        let activation = in_zone(state, Zone::Graveyard, "Chronosavant")
            .and_then(|id| ab_id(state, id, |ability| ability.kind == AbilityKind::Activated))
            .expect("Chronosavant's ability from P0's graveyard");
        runner
            .act(activation)
            .expect("Chronosavant's activation is paid");
    }
    runner.advance_until_stack_empty();
}

/// A driver run's scope: the opening its board gets, and each loop offer `offered_or_over` reads.
struct OfferFrames {
    opening: Opening,
    frames: Vec<GameState>,
}

thread_local! {
    static OFFER_FRAMES: std::cell::RefCell<Option<OfferFrames>> =
        const { std::cell::RefCell::new(None) };
}

/// Holds an `OfferFrames` scope on this thread; ends it on drop, a panicking driver's included.
struct OfferFramesScope;

impl OfferFramesScope {
    fn enter(opening: Opening) -> Self {
        OFFER_FRAMES.with(|scope| {
            scope.replace(Some(OfferFrames {
                opening,
                frames: Vec::new(),
            }))
        });
        Self
    }
}

impl Drop for OfferFramesScope {
    fn drop(&mut self) {
        OFFER_FRAMES.with(|scope| scope.take());
    }
}

/// The opening of the scope this thread holds, or each driver's own board outside one.
fn opening() -> Opening {
    OFFER_FRAMES.with(|scope| scope.borrow().as_ref().map_or(MAIN, |scope| scope.opening))
}

/// The offer frame `driver` read as its reading, its board given `opening`: the first recorded
/// frame with the reading's certificate and count, since a driver may decline an offer first.
fn offer_frame(
    db: &CardDatabase,
    opening: Opening,
    driver: fn(&CardDatabase) -> Option<Driven>,
) -> Option<GameState> {
    let _scope = OfferFramesScope::enter(opening);
    let Some(Driven::Offered { certificate, count }) = driver(db) else {
        return None;
    };
    // Taken before the frames are re-read, so reading them records nothing.
    let frames = OFFER_FRAMES.with(|scope| scope.take())?.frames;
    frames.into_iter().find(|frame| {
        matches!(
            offered_or_over(frame),
            Some(Driven::Offered { certificate: read, count: read_count })
                if read == certificate && read_count == count
        )
    })
}

/// Every `parts`-th offering driven row's name and the offer frame of its reading, from row `part`.
pub fn driven_offers(
    db: &CardDatabase,
    part: usize,
    parts: usize,
) -> Vec<(&'static str, GameState)> {
    CORPUS
        .iter()
        .skip(part)
        .step_by(parts)
        .filter_map(|row| match &row.spec {
            RowSpec::Driven { driver, .. } => {
                offer_frame(db, MAIN, *driver).map(|frame| (row.name, frame))
            }
            RowSpec::Gated(_) => None,
        })
        .collect()
}

/// The Chulane, Teller of Tales row's board played from P0's upkeep; the offer frame of its
/// reading.
pub fn chulane_selvala_bell_ringer_upkeep_offer(db: &CardDatabase) -> Option<GameState> {
    offer_frame(db, UPKEEP, drive_chulane_selvala_bell_ringer)
}

/// The Archaeomancer, Mnemonic Wall, Time Warp and Ghostly Flicker row's offer frame.
pub fn archaeomancer_time_warp_offer(db: &CardDatabase) -> Option<GameState> {
    offer_frame(db, MAIN, drive_archaeomancer_time_warp_offer)
}

/// The Chulane, Teller of Tales row's board played after P0 skips its next two turns through
/// Chronosavant; the offer frame of its reading.
pub fn chulane_selvala_bell_ringer_skipping_offer(db: &CardDatabase) -> Option<GameState> {
    offer_frame(db, CHRONOSAVANT_TWICE, drive_chulane_selvala_bell_ringer)
}

/// The engine's loop offer or the game's end, if `state` is either.
pub(crate) fn offered_or_over(state: &GameState) -> Option<Driven> {
    match &state.waiting_for {
        WaitingFor::LoopShortcut {
            certificate,
            schema,
            ..
        } => {
            OFFER_FRAMES.with(|scope| {
                if let Some(scope) = scope.borrow_mut().as_mut() {
                    scope.frames.push(state.clone());
                }
            });
            Some(Driven::Offered {
                certificate: Box::new(certificate.clone()),
                count: schema.iteration_count.clone(),
            })
        }
        WaitingFor::GameOver { .. } => state.game_end.map(|end| game_over(state, end)),
        _ => None,
    }
}

/// A game end, with the axes the loop detector that declared the winner's win marked falling for
/// that player.
fn game_over(state: &GameState, end: GameEnd) -> Driven {
    let GameEnd { winner, cause } = end;
    let falling = winner
        .map(|winner| {
            let rising = state.unbounded_rising.get(&winner);
            state
                .unbounded_resources
                .get(&winner)
                .into_iter()
                .flatten()
                .filter(|axis| !rising.is_some_and(|rising| rising.contains(axis)))
                .copied()
                .collect()
        })
        .unwrap_or_default();
    Driven::GameOver {
        winner,
        cause,
        falling,
    }
}

/// The confirmer's verdict on the newest span the current window's trace names.
fn newest_span_verdict(state: &GameState) -> Driven {
    match crate::game::play_trace::current_named(state).last() {
        None => Driven::NoSpanNamed,
        Some(span) => match crate::game::period_confirm::confirm(state, *span) {
            Ok(_) => Driven::SpanConfirmed,
            Err(refusal) => Driven::Refused(refusal),
        },
    }
}

/// CR 405.5: passes until the stack is empty or the engine offers the loop, answering each
/// trigger's target prompt with `trigger_target`; the offer or game end, if one stands.
fn settle_to_offer(
    runner: &mut GameRunner,
    trigger_target: Option<&TargetRef>,
) -> Result<Option<Driven>, crate::game::engine::EngineError> {
    for _ in 0..16 {
        if let Some(reading) = offered_or_over(runner.state()) {
            return Ok(Some(reading));
        }
        let action = match (&runner.state().waiting_for, trigger_target) {
            (WaitingFor::TriggerTargetSelection { .. }, Some(target)) => GameAction::ChooseTarget {
                target: Some(target.clone()),
            },
            _ if runner.state().stack.is_empty() => break,
            _ => GameAction::PassPriority,
        };
        runner.act(action)?;
    }
    Ok(offered_or_over(runner.state()))
}

/// CR 733.2a: `outlet` paying its mana-ability cost with `creature`, which its own text lets be
/// cast from where that cost put it, then that cast, cycle by cycle through `apply()` on a
/// four-seat board with `beside` until the engine offers the loop; the offer, or after four
/// cycles the newest span's verdict. `trigger_target` answers a payoff trigger's target (CR 117.1a: the cast waits for the stack
/// to empty).
fn drive_mana_outlet_offer(
    db: &CardDatabase,
    outlet: &str,
    beside: &[&str],
    creature: &str,
    land: &str,
    color: ManaType,
    trigger_target: Option<TargetRef>,
) -> Option<Driven> {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let outlet = scenario.add_real_card(P0, outlet, Zone::Battlefield, db);
    for card in beside {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    let creature = scenario.add_real_card(P0, creature, Zone::Battlefield, db);
    for seat in 0..4 {
        for _ in 0..8 {
            scenario.add_real_card(PlayerId(seat), land, Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    for _ in 0..4 {
        runner
            .act(GameAction::ActivateAbility {
                source_id: outlet,
                ability_index: 0,
                payment_mode: crate::types::game_state::CastPaymentMode::Auto,
            })
            .ok()?;
        runner
            .act(GameAction::SelectCards {
                cards: vec![creature],
            })
            .ok()?;
        runner
            .act(GameAction::ChooseManaColor {
                choice: crate::types::game_state::ManaChoice::SingleColor(color),
                count: 1,
            })
            .ok()?;
        if let Some(reading) = settle_to_offer(&mut runner, trigger_target.as_ref()).ok()? {
            return Some(reading);
        }
        let card_id = runner.state().objects.get(&creature)?.card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: creature,
                card_id,
                targets: Vec::new(),
                payment_mode: Default::default(),
            })
            .ok()?;
        if let Some(reading) = settle_to_offer(&mut runner, trigger_target.as_ref()).ok()? {
            return Some(reading);
        }
    }
    Some(newest_span_verdict(runner.state()))
}

/// Food Chain's "Add X mana of any one color, where X is 1 plus the exiled creature's mana value"
/// exiles Eternal Scourge ("You may cast this card from exile."), whose {3} recast leaves one mana:
/// +1 a repetition.
pub(crate) fn drive_food_chain_scourge_offer(db: &CardDatabase) -> Option<Driven> {
    drive_mana_outlet_offer(
        db,
        "Food Chain",
        &[],
        "Eternal Scourge",
        "Swamp",
        ManaType::Black,
        None,
    )
}

/// Food Chain exiles Squee, the Immortal ("You may cast this card from your graveyard or from
/// exile."), whose {1}{R}{R} recast leaves one of Food Chain's four mana: +1 a repetition.
pub(crate) fn drive_food_chain_squee_offer(db: &CardDatabase) -> Option<Driven> {
    drive_mana_outlet_offer(
        db,
        "Food Chain",
        &[],
        "Squee, the Immortal",
        "Mountain",
        ManaType::Red,
        None,
    )
}

/// Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.") sacrificing Gravecrawler,
/// cast back from the graveyard beside the Zombie Walking Corpse, while Altar of the Brood
/// ("Whenever another permanent you control enters, each opponent mills a card.") mills each
/// opponent once a cycle.
pub(crate) fn drive_altar_brood_offer(db: &CardDatabase) -> Option<Driven> {
    drive_mana_outlet_offer(
        db,
        "Phyrexian Altar",
        &["Altar of the Brood", "Walking Corpse"],
        "Gravecrawler",
        "Swamp",
        ManaType::Black,
        None,
    )
}

/// Phyrexian Altar sacrificing Gravecrawler beside Walking Corpse, while Blood Artist ("Whenever
/// this creature or another creature dies, target player loses 1 life and you gain 1 life.")
/// drains P1 once a cycle; each death may target any opponent, so the count is the opponents'
/// 19 + 20 + 20 = 59.
pub(crate) fn drive_altar_blood_artist_offer(db: &CardDatabase) -> Option<Driven> {
    drive_mana_outlet_offer(
        db,
        "Phyrexian Altar",
        &["Blood Artist", "Walking Corpse"],
        "Gravecrawler",
        "Swamp",
        ManaType::Black,
        Some(TargetRef::Player(P1)),
    )
}

/// Phyrexian Altar sacrificing Gravecrawler beside Walking Corpse, while Zulaport Cutthroat
/// ("Whenever this creature or another creature you control dies, each opponent loses 1 life and
/// you gain 1 life.") drains every opponent once a cycle.
pub(crate) fn drive_altar_zulaport_offer(db: &CardDatabase) -> Option<Driven> {
    drive_mana_outlet_offer(
        db,
        "Phyrexian Altar",
        &["Zulaport Cutthroat", "Walking Corpse"],
        "Gravecrawler",
        "Swamp",
        ManaType::Black,
        None,
    )
}

/// Grove of the Burnwillows ("{T}: Add {R} or {G}. Each opponent gains 1 life.") is a creature
/// under Nature's Revolt ("All lands are 2/2 creatures that are still lands."), so Marvin,
/// Murderous Mimic ("Marvin has all activated abilities of creatures you control that don't have
/// the same name as this creature.") has its abilities and Pili-Pala's ("{2}, {Q}: Add one mana of
/// any color."), while Tainted Remedy ("If an opponent would gain life, that player loses that
/// much life instead.") turns each opponent's gain into a loss: one Mountain's {R} floats, then
/// Marvin taps and untaps, cycle by cycle on a four-seat board, until the engine offers the loop.
pub(crate) fn drive_grove_marvin_offer(db: &CardDatabase) -> Option<Driven> {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let marvin = scenario.add_real_card(P0, "Marvin, Murderous Mimic", Zone::Battlefield, db);
    let pili_pala = scenario.add_real_card(P0, "Pili-Pala", Zone::Battlefield, db);
    for card in [
        "Grove of the Burnwillows",
        "Tainted Remedy",
        "Nature's Revolt",
    ] {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    let mountain = scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    for seat in 0..4 {
        for _ in 0..8 {
            scenario.add_real_card(PlayerId(seat), "Mountain", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    // CR 302.6 + CR 107.6: Marvin and Pili-Pala have been under P0's control since P0's turn began.
    let turn = runner.state().turn_number;
    for creature in [marvin, pili_pala] {
        let object = runner.state_mut().objects.get_mut(&creature)?;
        object.summoning_sick = false;
        object.entered_battlefield_turn = Some(turn.saturating_sub(1));
    }
    let described = |runner: &GameRunner, text: &str| {
        runner.state().objects[&marvin]
            .abilities
            .iter()
            .position(|a| a.description.as_deref().is_some_and(|d| d.contains(text)))
    };
    let activate = |runner: &mut GameRunner, source_id: ObjectId, ability_index: usize| {
        runner.act(GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })?;
        if matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ) {
            runner.act(GameAction::ChooseManaColor {
                choice: crate::types::game_state::ManaChoice::SingleColor(ManaType::Red),
                count: 1,
            })?;
        }
        Ok::<_, crate::game::engine::EngineError>(offered_or_over(runner.state()))
    };
    activate(&mut runner, mountain, 0).ok()?;
    // CR 613.1f: Marvin has the abilities it copies once the continuous effects are applied.
    let tap = described(&runner, "Add {R} or {G}")?;
    let untap = described(&runner, "{2}, {Q}")?;
    for _ in 0..5 {
        for ability in [tap, untap] {
            if let Some(reading) = activate(&mut runner, marvin, ability).ok()? {
                return Some(reading);
            }
        }
    }
    Some(newest_span_verdict(runner.state()))
}

/// Actions past a driver's stop within which P0 must get priority again.
const STOP_TAIL: usize = 400;

/// CR 733.2a: answers every frame with `answer` until the engine offers the loop or the game
/// ends; after `stop` actions, the newest span's verdict at P0's next priority.
fn answer_to_offer(
    runner: &mut GameRunner,
    stop: usize,
    answer: impl Fn(&GameState) -> GameAction,
) -> Result<Driven, DriveFailure> {
    for acted in 0..stop + STOP_TAIL {
        let state = runner.state();
        if let Some(reading) = offered_or_over(state) {
            return Ok(reading);
        }
        if acted >= stop
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            return Ok(newest_span_verdict(state));
        }
        let action = answer(state);
        if let Err(error) = runner.act(action.clone()) {
            return Err(DriveFailure::Rejected {
                action: Box::new(action),
                error: Box::new(error),
            });
        }
    }
    Err(DriveFailure::Exhausted)
}

/// No attack, no block, triggers in the order put, and every other priority passed.
fn pass_or_decline(state: &GameState) -> GameAction {
    match &state.waiting_for {
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        _ => GameAction::PassPriority,
    }
}

fn named_on(state: &GameState, ids: &im::Vector<ObjectId>, name: &str) -> Option<ObjectId> {
    ids.iter()
        .copied()
        .find(|id| state.objects[id].name == name)
}

/// CR 500.8: Hellkite Charger ("Whenever this creature attacks, you may pay {5}{R}{R}. If you do,
/// untap all attacking creatures and after this phase, there is an additional combat phase.")
/// wearing Bear Umbra, whose granted attack trigger untaps the seven Mountains that pay it,
/// attacks each combat until the engine offers the period: 5/5 with Umbra's "+2/+2" deals 7 a
/// combat, P1 at 23, ⌈23/7⌉ = 4.
pub(crate) fn drive_charger_umbra_offer(db: &CardDatabase) -> Option<Driven> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 30);
    let charger = scenario.add_real_card(P0, "Hellkite Charger", Zone::Battlefield, db);
    for _ in 0..7 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    let umbra = install_on_battlefield(runner.state_mut(), db, "Bear Umbra", P0)?;
    crate::game::effects::attach::attach_to(runner.state_mut(), umbra, charger);
    answer_to_offer(&mut runner, 2000, |state| match &state.waiting_for {
        // The paying trigger resolves after Umbra's untap, so the untapped Mountains pay it.
        WaitingFor::OrderTriggers { triggers, .. } => {
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            order.sort_by_key(|&at| !triggers[at].description.contains("pay"));
            GameAction::OrderTriggers { order }
        }
        WaitingFor::OptionalEffectChoice { .. } => {
            GameAction::DecideOptionalEffect { accept: true }
        }
        WaitingFor::DeclareAttackers { player, .. } if *player == P0 => {
            GameAction::DeclareAttackers {
                attacks: vec![(charger, crate::game::combat::AttackTarget::Player(P1))],
                bands: vec![],
            }
        }
        _ => pass_or_decline(state),
    })
    .ok()
}

/// CR 500.8 + CR 302.6: Najeela, the Blade-Blossom's "{W}{U}{B}{R}{G}: ... After this phase, there
/// is an additional combat phase. Activate only during combat.", paid by five Myr that Urtet,
/// Remnant of Memnarch untaps at each beginning of combat, while Sinister Monolith's "At the
/// beginning of combat on your turn, each opponent loses 1 life" drains P1 there: 1 a combat,
/// P1 at 18.
pub(crate) fn drive_najeela_urtet_offer(db: &CardDatabase) -> Option<Driven> {
    const MYR: [&str; 5] = [
        "Gold Myr",
        "Silver Myr",
        "Leaden Myr",
        "Iron Myr",
        "Copper Myr",
    ];
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 20);
    let najeela = scenario.add_real_card(P0, "Najeela, the Blade-Blossom", Zone::Battlefield, db);
    for card in ["Urtet, Remnant of Memnarch", "Sinister Monolith"] {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    let myr: Vec<ObjectId> = MYR
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    // CR 302.6: the Myr have been under P0's control since P0's turn began.
    let turn = runner.state().turn_number;
    for id in &myr {
        let object = runner.state_mut().objects.get_mut(id)?;
        object.summoning_sick = false;
        object.entered_battlefield_turn = Some(turn.saturating_sub(1));
    }
    let activated = |state: &GameState, id: ObjectId, mana: bool| {
        state.objects[&id].abilities.iter().position(|a| {
            a.kind == crate::types::ability::AbilityKind::Activated
                && crate::game::mana_abilities::is_mana_ability(a) == mana
        })
    };
    answer_to_offer(&mut runner, 2000, |state| match &state.waiting_for {
        WaitingFor::Priority { player }
            if *player == P0 && state.phase == Phase::BeginCombat && state.stack.is_empty() =>
        {
            let untapped = myr.iter().copied().find(|id| !state.objects[id].tapped);
            let source = untapped.or((state.players[0].mana_pool.total() >= 5).then_some(najeela));
            source
                .and_then(|source| {
                    Some(GameAction::ActivateAbility {
                        source_id: source,
                        ability_index: activated(state, source, untapped.is_some())?,
                        payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                    })
                })
                .unwrap_or(GameAction::PassPriority)
        }
        _ => pass_or_decline(state),
    })
    .ok()
}

/// CR 500.7: Time Warp on its caster each precombat main, with Ghostly Flicker blinking
/// Archaeomancer (returning Time Warp) and Mnemonic Wall (returning Flicker), on eight Islands;
/// Time Warp's "Target player takes an extra turn after this one" draws one card a turn from a
/// 24-card library: 24 (CR 504.1, CR 704.5b).
pub(crate) fn drive_archaeomancer_time_warp_offer(db: &CardDatabase) -> Option<Driven> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 25]);
    scenario.with_library_top(P1, &["Island"; 25]);
    for card in ["Archaeomancer", "Mnemonic Wall"]
        .into_iter()
        .chain(["Island"; 8])
    {
        scenario.add_real_card(P0, card, Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Time Warp", Zone::Hand, db);
    scenario.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    answer_to_offer(&mut runner, 4000, |state| {
        let player = &state.players[0];
        let islands = state
            .battlefield
            .iter()
            .filter(|id| state.objects[id].name == "Island" && !state.objects[id].tapped)
            .count();
        let named = |ids: &im::Vector<ObjectId>, name: &str| named_on(state, ids, name);
        match &state.waiting_for {
            WaitingFor::Priority { player: seat }
                if *seat == P0
                    && state.active_player == P0
                    && state.phase == Phase::PreCombatMain
                    && state.stack.is_empty() =>
            {
                let warp = named(&player.hand, "Time Warp").filter(|_| islands >= 8);
                let flicker = named(&player.hand, "Ghostly Flicker")
                    .filter(|_| islands >= 3 && named(&player.graveyard, "Time Warp").is_some());
                warp.or(flicker)
                    .map_or(GameAction::PassPriority, |spell| GameAction::CastSpell {
                        object_id: spell,
                        card_id: state.objects[&spell].card_id,
                        targets: vec![],
                        payment_mode: Default::default(),
                    })
            }
            WaitingFor::TargetSelection { target_slots, .. } => {
                let mut targets: Vec<TargetRef> = Vec::new();
                for slot in target_slots {
                    let pick = slot
                        .legal_targets
                        .iter()
                        .find(|target| **target == TargetRef::Player(P0))
                        .or_else(|| {
                            slot.legal_targets.iter().find(|target| {
                                matches!(target, TargetRef::Object(id)
                                    if matches!(state.objects[id].name.as_str(), "Archaeomancer" | "Mnemonic Wall"))
                                    && !targets.contains(target)
                            })
                        })
                        .cloned();
                    targets.extend(pick);
                }
                GameAction::SelectTargets { targets }
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                source_id,
                ..
            } => {
                let wanted = match source_id.map(|id| state.objects[&id].name.as_str()) {
                    Some("Archaeomancer") => "Time Warp",
                    _ => "Ghostly Flicker",
                };
                GameAction::SelectTargets {
                    targets: target_slots
                        .iter()
                        .filter_map(|slot| {
                            slot.legal_targets
                                .iter()
                                .find(|target| matches!(target, TargetRef::Object(id) if state.objects[id].name == wanted))
                                .cloned()
                        })
                        .collect(),
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            _ => pass_or_decline(state),
        }
    })
    .ok()
}

/// CR 723.3c + CR 603.2 + CR 400.7: Blazing Firesinger ("This creature enters prepared.") casts
/// its prepared Seething Song copy ("Add {R}{R}{R}{R}{R}.") for {2}{R}, and Displacer Kitten
/// ("Whenever you cast a noncreature spell, exile up to one target nonland permanent you control,
/// then return that card to the battlefield under its owner's control.") blinks Firesinger, which
/// re-enters prepared as a new object with a new copy in exile, cycle by cycle until the engine
/// offers the loop. Firesinger is cast from hand onto six Mountains, so it enters prepared through
/// its own replacement.
pub(crate) fn drive_kitten_firesinger_offer(db: &CardDatabase) -> Option<Driven> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Displacer Kitten", Zone::Battlefield, db);
    let firesinger = scenario.add_real_card(P0, "Blazing Firesinger", Zone::Hand, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = crate::types::game_state::LoopDetectionMode::Interactive;
    let card_id = runner.state().objects.get(&firesinger)?.card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: firesinger,
            card_id,
            targets: Vec::new(),
            payment_mode: Default::default(),
        })
        .ok()?;
    answer_to_offer(&mut runner, 400, |state| match &state.waiting_for {
        WaitingFor::Priority { player }
            if *player == P0
                && state.stack.is_empty()
                && state
                    .objects
                    .get(&firesinger)
                    .is_some_and(|object| object.prepared.is_some()) =>
        {
            GameAction::CastPreparedCopy { source: firesinger }
        }
        WaitingFor::TriggerTargetSelection { .. } => GameAction::ChooseTarget {
            target: Some(TargetRef::Object(firesinger)),
        },
        _ => pass_or_decline(state),
    })
    .ok()
}

/// Drive one live drain cascade of `cards` to its first `GameOver`: a detector-declared win from
/// P1's recorded falling life. P1 starts at 200 life, so no life total reaches 0 first.
fn drive_live_drain(db: &CardDatabase, cards: &[&str]) -> Option<Driven> {
    let mut board = build_drain_board(db, cards, 200)?;
    seed_lifegain_cascade(&mut board);
    let trace = drive_pass_priority(&mut board, 40);
    first_gameover_beat(&trace)?;
    let state = board.runner.state();
    state.game_end.map(|end| game_over(state, end))
}

// ===========================================================================
// Live drivers: each row's cards played through `apply()` by [`scored`].
// ===========================================================================

/// What a driver does at P0's priority, or at the one prompt it answers itself.
type Play = fn(&GameState) -> Option<GameAction>;
/// How a driver ranks the legal answers to a prompt it does not answer itself.
type Score = fn(&GameState, &GameAction) -> i32;

/// The stop of a driver whose row is offered, past every frame its offer stands at.
const OFFER_STOP: usize = 400;

/// `play` first; otherwise pass priority, declare no attack or block, pay a cost with its
/// best-scored choices, take the first zone cards offered, and answer any other prompt with its
/// best-scored legal action (earliest on ties).
fn scored(play: Play, score: Score) -> impl Fn(&GameState) -> GameAction {
    move |state| {
        if let Some(action) = play(state) {
            return action;
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::PayCost { choices, count, .. } => {
                let mut ranked = choices.clone();
                ranked.sort_by_key(|&choice| {
                    std::cmp::Reverse(score(
                        state,
                        &GameAction::SelectCards {
                            cards: vec![choice],
                        },
                    ))
                });
                ranked.truncate(*count);
                GameAction::SelectCards { cards: ranked }
            }
            WaitingFor::EffectZoneChoice { cards, count, .. } => GameAction::SelectCards {
                cards: cards.iter().copied().take(*count).collect(),
            },
            _ => crate::ai_support::legal_actions(state)
                .into_iter()
                .filter(|action| {
                    !matches!(
                        action,
                        GameAction::PassPriority
                            | GameAction::CancelCast
                            | GameAction::DeclineShortcut
                            | GameAction::DeclareShortcut { .. }
                            | GameAction::UntapLandForMana { .. }
                            | GameAction::UnspendPoolMana { .. }
                            | GameAction::BackToManaPayment
                            | GameAction::Concede { .. }
                    )
                })
                .enumerate()
                .max_by_key(|(at, action)| (score(state, action), std::cmp::Reverse(*at)))
                .map_or(GameAction::PassPriority, |(_, action)| action),
        }
    }
}

/// Plays `runner` with [`scored`] to `stop`.
fn played(mut runner: GameRunner, stop: usize, play: Play, score: Score) -> Option<Driven> {
    answer_to_offer(&mut runner, stop, scored(play, score)).ok()
}

/// A row's two-seat board, built and not yet played.
pub(crate) struct Board {
    runner: GameRunner,
    stop: usize,
    play: Play,
    score: Score,
}

/// A removal spell P1 holds with the lands that pay for it, and the permanent it is cast at.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct Response {
    pub(crate) card: &'static str,
    pub(crate) land: &'static str,
    pub(crate) lands: usize,
    pub(crate) target: &'static str,
}

/// Whether a seat keeps its spell in hand or casts it, such as P1's [`Response`].
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub(crate) enum Stance {
    Holds,
    Casts,
}

impl Board {
    pub(crate) fn played(self) -> Option<Driven> {
        played(self.runner, self.stop, self.play, self.score)
    }

    /// The board played to its reading, and the state it stopped at.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn played_to(mut self) -> (Result<Driven, DriveFailure>, GameState) {
        let reading = answer_to_offer(&mut self.runner, self.stop, scored(self.play, self.score));
        (reading, self.runner.state().clone())
    }

    /// The board played with P1 armed with `response` under `stance`: the reading and the final
    /// state.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn against(
        mut self,
        response: &Response,
        stance: Stance,
    ) -> (Result<Driven, DriveFailure>, GameState) {
        let answer = scored(self.play, self.score);
        let reading = answer_to_offer(&mut self.runner, self.stop, |state| match stance {
            Stance::Casts => response_action(state, response).unwrap_or_else(|| answer(state)),
            Stance::Holds => answer(state),
        });
        (reading, self.runner.state().clone())
    }

    /// The board played until `reached` holds at P0's priority, or to its stop: the state it
    /// stopped at.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn played_until(mut self, reached: impl Fn(&GameState) -> bool) -> GameState {
        let answer = scored(self.play, self.score);
        for _ in 0..self.stop {
            let state = self.runner.state();
            if holds_priority(state) && reached(state) {
                break;
            }
            if self.runner.act(answer(state)).is_err() {
                break;
            }
        }
        self.runner.state().clone()
    }
}

/// `armed`'s card in P1's hand and its lands on P1's battlefield.
fn arm(sc: &mut GameScenario, db: &CardDatabase, armed: Option<&Response>) -> Option<()> {
    let Some(response) = armed else {
        return Some(());
    };
    put(sc, db, P1, response.card, Zone::Hand)?;
    put_n(sc, db, P1, response.land, Zone::Battlefield, response.lands)
}

/// CR 117.7 + CR 601.2c: P1 casts `response` at its first priority over a nonempty stack and
/// targets the permanent it names.
#[cfg_attr(not(test), allow(dead_code))]
fn response_action(state: &GameState, response: &Response) -> Option<GameAction> {
    if state.waiting_for.acting_player()? != P1 {
        return None;
    }
    match &state.waiting_for {
        WaitingFor::Priority { .. } if !state.stack.is_empty() => state.players[1]
            .hand
            .iter()
            .copied()
            .find(|id| state.objects[id].name == response.card)
            .map(|id| cast_id(state, id)),
        WaitingFor::TargetSelection { .. } => crate::ai_support::legal_actions(state)
            .into_iter()
            .find(|action| names_card(state, action, response.target) > 0),
        _ => None,
    }
}

/// A negative control's reading: `Resolved` when `reached` holds of the frame it stopped at and
/// that step named no span, the reading itself when a span is named, `None` when not reached.
fn control(
    mut runner: GameRunner,
    stop: usize,
    play: Play,
    score: Score,
    reached: fn(&GameState) -> bool,
) -> Option<Driven> {
    let reading = answer_to_offer(&mut runner, stop, scored(play, score)).ok()?;
    if !reached(runner.state()) {
        return None;
    }
    Some(match reading {
        Driven::NoSpanNamed => Driven::Resolved,
        other @ (Driven::Offered { .. }
        | Driven::Refused(_)
        | Driven::SpanConfirmed
        | Driven::Resolved
        | Driven::GameOver { .. }) => other,
    })
}

fn holds_priority(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
}

/// P0 holds priority on an empty stack.
fn idle(state: &GameState) -> bool {
    holds_priority(state) && state.stack.is_empty()
}

fn on_bf(state: &GameState, name: &str) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].name == name)
        .collect()
}

fn untapped_ids(state: &GameState, name: &str) -> Vec<ObjectId> {
    on_bf(state, name)
        .into_iter()
        .filter(|id| !state.objects[id].tapped)
        .collect()
}

fn untapped(state: &GameState, name: &str) -> usize {
    untapped_ids(state, name).len()
}

/// P0's `name` card in `zone`.
fn in_zone(state: &GameState, zone: Zone, name: &str) -> Option<ObjectId> {
    crate::game::targeting::zone_object_ids(state, zone)
        .into_iter()
        .find(|id| state.objects[id].name == name && state.objects[id].owner == P0)
}

fn pool(state: &GameState) -> usize {
    state.players[0].mana_pool.total()
}

fn plus_counters(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn is_mana(ability: &AbilityDefinition) -> bool {
    ability.kind == AbilityKind::Activated && crate::game::mana_abilities::is_mana_ability(ability)
}

fn nonmana(ability: &AbilityDefinition) -> bool {
    ability.kind == AbilityKind::Activated && !crate::game::mana_abilities::is_mana_ability(ability)
}

/// An activated ability whose rules text contains `text`.
fn has(text: &'static str) -> impl Fn(&AbilityDefinition) -> bool + Copy {
    move |ability| {
        ability.kind == AbilityKind::Activated
            && ability
                .description
                .as_deref()
                .is_some_and(|description| description.contains(text))
    }
}

fn ab_id(
    state: &GameState,
    id: ObjectId,
    which: impl Fn(&AbilityDefinition) -> bool,
) -> Option<GameAction> {
    let ability_index = state.objects.get(&id)?.abilities.iter().position(which)?;
    Some(GameAction::ActivateAbility {
        source_id: id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
}

/// The ability `which` admits on the first `name` permanent that has one, untapped ones first.
fn ab(
    state: &GameState,
    name: &str,
    which: impl Fn(&AbilityDefinition) -> bool + Copy,
) -> Option<GameAction> {
    let mut ids = on_bf(state, name);
    ids.sort_by_key(|id| state.objects[id].tapped);
    ids.into_iter().find_map(|id| ab_id(state, id, which))
}

fn cast_id(state: &GameState, id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: id,
        card_id: state.objects[&id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn cast(state: &GameState, zone: Zone, name: &str) -> Option<GameAction> {
    in_zone(state, zone, name).map(|id| cast_id(state, id))
}

fn tap_for_mana(state: &GameState, name: &str) -> Option<GameAction> {
    untapped_ids(state, name)
        .first()
        .and_then(|id| ab_id(state, *id, is_mana))
}

fn names_card(state: &GameState, action: &GameAction, name: &str) -> i32 {
    action
        .related_object_ids()
        .iter()
        .filter(|id| state.objects.get(id).is_some_and(|o| o.name == name))
        .count() as i32
}

fn names_id(action: &GameAction, id: Option<ObjectId>) -> i32 {
    id.map_or(0, |id| i32::from(action.related_object_ids().contains(&id)))
}

fn targets_player(action: &GameAction, player: PlayerId) -> i32 {
    let target = TargetRef::Player(player);
    i32::from(match action {
        GameAction::ChooseTarget { target: chosen } => chosen.as_ref() == Some(&target),
        GameAction::SelectTargets { targets } => targets.contains(&target),
        _ => false,
    })
}

fn chooses_color(action: &GameAction, color: ManaType) -> i32 {
    i32::from(matches!(
        action,
        GameAction::ChooseManaColor { choice: ManaChoice::SingleColor(chosen), .. } if *chosen == color
    ))
}

fn accepts(action: &GameAction) -> i32 {
    i32::from(matches!(
        action,
        GameAction::DecideOptionalEffect { accept: true }
    ))
}

fn top_name(state: &GameState) -> Option<&str> {
    state
        .stack
        .last()
        .and_then(|entry| state.objects.get(&entry.id))
        .map(|object| object.name.as_str())
}

fn newest(state: &GameState, name: &str) -> Option<ObjectId> {
    on_bf(state, name).into_iter().max()
}

fn nontoken(state: &GameState, name: &str) -> Option<ObjectId> {
    on_bf(state, name)
        .into_iter()
        .find(|id| !state.objects[id].is_token)
}

/// The legal attack declaration with the most attackers.
fn widest_attack(state: &GameState) -> Option<GameAction> {
    if !matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
        return None;
    }
    crate::ai_support::legal_actions(state)
        .into_iter()
        .filter(|action| matches!(action, GameAction::DeclareAttackers { .. }))
        .enumerate()
        .max_by_key(|(at, action)| match action {
            GameAction::DeclareAttackers { attacks, .. } => (attacks.len(), std::cmp::Reverse(*at)),
            _ => (0, std::cmp::Reverse(*at)),
        })
        .map(|(_, action)| action)
}

/// The newest Combat Celebrant attacks P1 alone, so each repetition attacks with what it made.
fn newest_celebrant_attack(state: &GameState) -> Option<GameAction> {
    if !matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
        return None;
    }
    Some(GameAction::DeclareAttackers {
        attacks: vec![(
            newest(state, "Combat Celebrant")?,
            crate::game::combat::AttackTarget::Player(P1),
        )],
        bands: vec![],
    })
}

/// A two-seat board at P0's precombat main, or at the start an `offer_frame` scope's opening
/// names with its board, each library `library` Islands deep.
fn scenario(db: &CardDatabase, library: usize) -> Option<GameScenario> {
    let opening = opening();
    let mut sc = GameScenario::new();
    sc.at_phase(opening.start);
    for seat in [P0, P1] {
        put_n(&mut sc, db, seat, "Island", Zone::Library, library)?;
    }
    (opening.board)(db, &mut sc)?;
    Some(sc)
}

/// `name` from `db` in `player`'s `zone`, or `None` when `db` lacks it.
fn put(
    sc: &mut GameScenario,
    db: &CardDatabase,
    player: PlayerId,
    name: &str,
    zone: Zone,
) -> Option<ObjectId> {
    db.get_face_by_name(name)?;
    Some(sc.add_real_card(player, name, zone, db))
}

fn put_n(
    sc: &mut GameScenario,
    db: &CardDatabase,
    player: PlayerId,
    name: &str,
    zone: Zone,
    n: usize,
) -> Option<()> {
    for _ in 0..n {
        put(sc, db, player, name, zone)?;
    }
    Some(())
}

/// CR 302.6: every permanent has been under its controller's control since the turn began.
fn finish(sc: GameScenario) -> GameRunner {
    let mut runner = sc.build();
    let state = runner.state_mut();
    state.loop_detection = LoopDetectionMode::Interactive;
    let turn = state.turn_number;
    let ids: Vec<ObjectId> = state.battlefield.iter().copied().collect();
    for id in ids {
        if let Some(object) = state.objects.get_mut(&id) {
            object.summoning_sick = false;
            object.entered_battlefield_turn = Some(turn.saturating_sub(1));
        }
    }
    crate::game::layers::mark_layers_full(state);
    crate::game::public_state::finalize_public_state(state);
    (opening().play)(&mut runner);
    runner
}

/// `name` onto P0's battlefield outside an action, attached to `host` when given.
fn install(
    runner: &mut GameRunner,
    db: &CardDatabase,
    name: &str,
    host: Option<ObjectId>,
) -> Option<ObjectId> {
    let state = runner.state_mut();
    let id = install_on_battlefield(state, db, name, P0)?;
    if let Some(host) = host {
        crate::game::effects::attach::attach_to(state, id, host);
    }
    crate::game::layers::mark_layers_full(state);
    crate::game::public_state::finalize_public_state(state);
    Some(id)
}

fn set_plus_counters(runner: &mut GameRunner, id: ObjectId, n: u32) -> Option<()> {
    let state = runner.state_mut();
    state
        .objects
        .get_mut(&id)?
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, n);
    crate::game::layers::mark_layers_full(state);
    Some(())
}

/// Walking Ballista "Remove a +1/+1 counter from this creature: It deals 1 damage to any target"
/// at P1, lifelinked by Heliod's "{1}{W}: Another target creature gains lifelink until end of
/// turn", and Heliod's "Whenever you gain life, put a +1/+1 counter on target creature or
/// enchantment you control" returns the counter: 1 damage a repetition, P1 at 19 (CR 120.3a).
pub(crate) fn heliod_ballista_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Heliod, Sun-Crowned", Zone::Battlefield)?;
    let ballista = put(&mut sc, db, P0, "Walking Ballista", Zone::Battlefield)?;
    put_n(&mut sc, db, P0, "Plains", Zone::Battlefield, 2)?;
    arm(&mut sc, db, armed)?;
    let mut runner = finish(sc);
    set_plus_counters(&mut runner, ballista, 2)?;
    Some(Board {
        runner,
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) {
                return None;
            }
            let ballista = *on_bf(s, "Walking Ballista").first()?;
            if !s.objects[&ballista]
                .keywords
                .contains(&crate::types::keywords::Keyword::Lifelink)
            {
                return tap_for_mana(s, "Plains").or_else(|| ab(s, "Heliod, Sun-Crowned", nonmana));
            }
            ab_id(s, ballista, has("Remove"))
        },
        score: |s, a| {
            targets_player(a, P1) * 3
                + names_card(s, a, "Walking Ballista")
                + chooses_color(a, ManaType::White)
        },
    })
}

fn drive_heliod_ballista(db: &CardDatabase) -> Option<Driven> {
    heliod_ballista_board(db, None)?.played()
}

/// Relic of Legends "Tap an untapped legendary creature you control: Add one mana of any color"
/// taps Kilo ("Whenever Kilo becomes tapped, proliferate") and Freed from the Real's "{U}: Untap
/// enchanted creature" untaps it, with `payoffs` beside them, read at `stop`.
fn kilo_board(
    db: &CardDatabase,
    payoffs: &[&str],
    stop: usize,
    armed: Option<&Response>,
) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    let kilo = put(&mut sc, db, P0, "Kilo, Apogee Mind", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Relic of Legends", Zone::Battlefield)?;
    arm(&mut sc, db, armed)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Freed from the Real", Some(kilo))?;
    for payoff in payoffs {
        install(&mut runner, db, payoff, None)?;
    }
    Some(Board {
        runner,
        stop,
        play: |s| {
            if !idle(s) {
                return None;
            }
            if untapped(s, "Kilo, Apogee Mind") > 0 {
                return ab(s, "Relic of Legends", has("legendary"));
            }
            (pool(s) >= 1)
                .then(|| ab(s, "Freed from the Real", has("Untap")))
                .flatten()
        },
        score: |s, a| names_card(s, a, "Kilo, Apogee Mind") * 2 + chooses_color(a, ManaType::Blue),
    })
}

/// [`kilo_board`] played unarmed.
#[cfg(test)]
pub(crate) fn drive_kilo(db: &CardDatabase, payoffs: &[&str], stop: usize) -> Option<Driven> {
    kilo_board(db, payoffs, stop, None)?.played()
}

/// Scheming Aspirant "Whenever you proliferate, each opponent loses 2 life and you gain 2 life"
/// on the Kilo loop: 2 a repetition, ⌈18/2⌉ = 9.
pub(crate) fn kilo_aspirant_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    kilo_board(db, &["Scheming Aspirant"], OFFER_STOP, armed)
}

fn drive_kilo_aspirant(db: &CardDatabase) -> Option<Driven> {
    kilo_aspirant_board(db, None)?.played()
}

/// Aang "When Aang enters, airbend up to one other target creature or spell" and Appa "When
/// Appa enters, airbend any number of other target nonland permanents you control" exile each
/// other to be cast "for {2}", which Doc Aurlock's "Spells you cast from your graveyard or from
/// exile cost {2} less to cast" makes free, and Appa's "Whenever you cast a spell from exile,
/// create a 1/1 white Ally creature token" makes a token each cast with nothing bounding it.
fn drive_doc_aang_appa(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(
        &mut sc,
        db,
        P0,
        "Doc Aurlock, Grizzled Genius",
        Zone::Battlefield,
    )?;
    put(
        &mut sc,
        db,
        P0,
        "Appa, Steadfast Guardian",
        Zone::Battlefield,
    )?;
    put(&mut sc, db, P0, "Aang, Swift Savior", Zone::Hand)?;
    for land in ["Plains", "Island", "Island"] {
        put(&mut sc, db, P0, land, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Aang, Swift Savior")
                .or_else(|| cast(s, Zone::Exile, "Aang, Swift Savior"))
                .or_else(|| cast(s, Zone::Exile, "Appa, Steadfast Guardian"))
        },
        |s, a| {
            if matches!(
                s.waiting_for,
                WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. }
            ) {
                // Doc Aurlock's cost reduction must stay on the battlefield.
                if names_card(s, a, "Doc Aurlock, Grizzled Genius") > 0 {
                    return -9;
                }
                let aang_entering = !on_bf(s, "Aang, Swift Savior").is_empty()
                    && on_bf(s, "Appa, Steadfast Guardian").len() == 1
                    && top_name(s) == Some("Aang, Swift Savior");
                return if aang_entering {
                    names_card(s, a, "Appa, Steadfast Guardian") * 3
                } else {
                    names_card(s, a, "Aang, Swift Savior") * 3
                        + names_card(s, a, "Appa, Steadfast Guardian")
                };
            }
            accepts(a)
                + names_card(s, a, "Appa, Steadfast Guardian")
                + names_card(s, a, "Aang, Swift Savior")
        },
    )
}

/// Basalt Monolith "{T}: Add {C}{C}{C}" and "{3}: Untap this artifact", copied by Rings of
/// Brighthearth's "you may pay {2}. If you do, copy that ability": two taps' {C}{C}{C}{C}{C}{C}
/// against {3} + {2} nets {C} a repetition.
fn drive_basalt_rings_offer(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Basalt Monolith", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Rings of Brighthearth", Zone::Battlefield)?;
    put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 2)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !holds_priority(s) {
                return None;
            }
            if untapped(s, "Basalt Monolith") > 0 {
                return ab(s, "Basalt Monolith", is_mana);
            }
            if !s.stack.is_empty() {
                return None;
            }
            if pool(s) < 5 {
                if let Some(wastes) = tap_for_mana(s, "Wastes") {
                    return Some(wastes);
                }
            }
            (pool(s) >= 3)
                .then(|| ab(s, "Basalt Monolith", nonmana))
                .flatten()
        },
        |s, a| accepts(a) + names_card(s, a, "Basalt Monolith"),
    )
}

/// Grim Monolith "{T}: Add {C}{C}{C}" and "{4}: Untap this artifact", which Power Artifact's
/// "Enchanted artifact's activated abilities cost {2} less to activate" makes {2}: +{C}.
fn drive_grim_power(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let grim = put(&mut sc, db, P0, "Grim Monolith", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Power Artifact", Some(grim))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Grim Monolith").or_else(|| {
                (pool(s) >= 2)
                    .then(|| ab(s, "Grim Monolith", nonmana))
                    .flatten()
            })
        },
        |s, a| names_card(s, a, "Grim Monolith"),
    )
}

/// Palinchron "When this creature enters, untap up to seven lands" and Deadeye Navigator's "{1}{U}:
/// Exile this creature, then return it to the battlefield under your control" on seven Islands:
/// seven {U} against {1}{U} nets five.
fn drive_palinchron_deadeye(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Deadeye Navigator", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Palinchron", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Island", Zone::Battlefield, 7)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Palinchron")
                .or_else(|| tap_for_mana(s, "Island"))
                .or_else(|| {
                    (pool(s) >= 2)
                        .then(|| {
                            ab(s, "Palinchron", |a| {
                                nonmana(a)
                                    && !a
                                        .description
                                        .as_deref()
                                        .is_some_and(|d| d.contains("owner's hand"))
                            })
                        })
                        .flatten()
                })
        },
        |s, a| {
            names_card(s, a, "Island")
                + names_card(s, a, "Palinchron")
                + chooses_color(a, ManaType::Blue)
                + accepts(a)
        },
    )
}

/// Devoted Druid "{T}: Add {G}" and "Put a -1/-1 counter on this creature: Untap this creature",
/// with Vizier of Remedies putting "that many -1/-1 counters minus one": +{G}, no counter.
pub(crate) fn druid_vizier_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Devoted Druid", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Vizier of Remedies", Zone::Battlefield)?;
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Devoted Druid").or_else(|| ab(s, "Devoted Druid", nonmana))
        },
        score: |s, a| names_card(s, a, "Devoted Druid"),
    })
}

fn drive_druid_vizier(db: &CardDatabase) -> Option<Driven> {
    druid_vizier_board(db, None)?.played()
}

/// Isochron Scepter "{2}, {T}: You may copy the exiled card" with Dramatic Reversal "Untap all
/// nonland permanents you control" over two Sol Rings ("{T}: Add {C}{C}"): {C}{C}{C}{C} against {2}.
fn drive_scepter_reversal(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Isochron Scepter", Zone::Hand)?;
    put(&mut sc, db, P0, "Dramatic Reversal", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Sol Ring", Zone::Battlefield, 2)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Isochron Scepter")
                .or_else(|| tap_for_mana(s, "Sol Ring"))
                .or_else(|| {
                    (pool(s) >= 2 && untapped(s, "Isochron Scepter") > 0)
                        .then(|| ab(s, "Isochron Scepter", nonmana))
                        .flatten()
                })
        },
        |s, a| accepts(a) + names_card(s, a, "Dramatic Reversal"),
    )
}

/// Grand Architect "Tap an untapped blue creature you control: Add {C}{C}" taps Pili-Pala, made
/// blue by "{U}: Target artifact creature becomes blue until end of turn", whose "{2}, {Q}: Add one
/// mana of any color" untaps it: +1 colored.
fn drive_pili_architect(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Grand Architect", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Pili-Pala", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Island", Zone::Battlefield)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            let pili = *on_bf(s, "Pili-Pala").first()?;
            if !s.objects[&pili].color.contains(&ManaColor::Blue) {
                if untapped(s, "Island") > 0 {
                    return ab(s, "Island", is_mana);
                }
                return ab(s, "Grand Architect", |a| {
                    nonmana(a)
                        && a.description
                            .as_deref()
                            .is_some_and(|d| d.contains("becomes blue"))
                });
            }
            if !s.objects[&pili].tapped {
                return ab(s, "Grand Architect", is_mana);
            }
            (pool(s) >= 2)
                .then(|| ab(s, "Pili-Pala", is_mana))
                .flatten()
        },
        |s, a| names_card(s, a, "Pili-Pala") * 2 + chooses_color(a, ManaType::Blue),
    )
}

/// Bloom Tender "{T}: For each color among permanents you control, add one mana of that color"
/// with Freed from the Real (blue) on it: {G}{U} against Freed's "{U}: Untap enchanted creature".
fn drive_bloom_freed(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let bloom = put(&mut sc, db, P0, "Bloom Tender", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Freed from the Real", Some(bloom))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Bloom Tender").or_else(|| {
                (pool(s) >= 1)
                    .then(|| ab(s, "Freed from the Real", has("Untap")))
                    .flatten()
            })
        },
        |s, a| names_card(s, a, "Bloom Tender") + chooses_color(a, ManaType::Blue),
    )
}

/// Priest of Titania "{T}: Add {G} for each Elf on the battlefield" (five) against Umbral Mantle's
/// "{3}, {Q}: This creature gets +2/+2 until end of turn": +{G}{G}.
fn drive_priest_mantle(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let priest = put(&mut sc, db, P0, "Priest of Titania", Zone::Battlefield)?;
    put_n(&mut sc, db, P0, "Llanowar Elves", Zone::Battlefield, 4)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Umbral Mantle", Some(priest))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Priest of Titania").or_else(|| {
                (pool(s) >= 3)
                    .then(|| ab(s, "Priest of Titania", nonmana))
                    .flatten()
            })
        },
        |s, a| names_card(s, a, "Priest of Titania"),
    )
}

/// Dockside Extortionist "create X Treasure tokens, where X is the number of artifacts and
/// enchantments your opponents control" (six Ornithopters) bounced by Temur Sabertooth's "{1}{G}:
/// You may return another creature you control to its owner's hand" and recast for {1}{R}: six
/// Treasures against four mana (CR 111.10a).
fn drive_dockside_sabertooth(db: &CardDatabase) -> Option<Driven> {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    put(&mut sc, db, P0, "Temur Sabertooth", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Dockside Extortionist", Zone::Battlefield)?;
    for land in ["Forest", "Forest", "Mountain", "Mountain"] {
        put(&mut sc, db, P0, land, Zone::Battlefield)?;
    }
    put_n(&mut sc, db, P1, "Ornithopter", Zone::Battlefield, 6)?;
    for seat in [P0, P1] {
        put_n(&mut sc, db, seat, "Forest", Zone::Library, 10)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Dockside Extortionist")
                .or_else(|| ab(s, "Temur Sabertooth", nonmana))
        },
        |s, a| names_card(s, a, "Dockside Extortionist") * 2 + accepts(a),
    )
}

/// Selvala "{G}, {T}: Add X mana in any combination of colors, where X is the greatest power among
/// creatures you control" (Ancient Brontodon, 9) against Staff of Domination's "{3}, {T}: Untap
/// target creature" and "{1}: Untap this artifact": nine against five, +4.
fn drive_selvala_staff(db: &CardDatabase) -> Option<Driven> {
    selvala_staff_board(db, &["Ancient Brontodon"])?.played()
}

/// [`drive_selvala_staff`]'s board with `creatures` beside Selvala.
fn selvala_staff_board(db: &CardDatabase, creatures: &[&str]) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    for card in ["Selvala, Heart of the Wilds", "Staff of Domination"]
        .iter()
        .chain(creatures)
        .chain(&["Forest"])
    {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            if let WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::AnyCombination { count, .. },
                ..
            } = &s.waiting_for
            {
                return Some(GameAction::ChooseManaColor {
                    choice: ManaChoice::Combination(vec![ManaType::Green; *count]),
                    count: 1,
                });
            }
            if !idle(s) {
                return None;
            }
            if untapped(s, "Selvala, Heart of the Wilds") > 0 {
                if pool(s) == 0 {
                    if let Some(forest) = tap_for_mana(s, "Forest") {
                        return Some(forest);
                    }
                }
                return ab(s, "Selvala, Heart of the Wilds", is_mana);
            }
            let staff_untapped = untapped(s, "Staff of Domination") > 0;
            if staff_untapped && pool(s) >= 3 {
                return ab(s, "Staff of Domination", has("{3}"));
            }
            if !staff_untapped && pool(s) >= 1 {
                return ab(s, "Staff of Domination", has("{1}"));
            }
            None
        },
        score: |s, a| {
            names_card(s, a, "Selvala, Heart of the Wilds") + chooses_color(a, ManaType::Green)
        },
    })
}

/// Faeburrow Elder "{T}: For each color among permanents you control, add one mana of that color"
/// with Pemmin's Aura (blue) on it: {G}{W}{U} against "{U}: Untap enchanted creature".
fn drive_faeburrow_pemmin(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let elder = put(&mut sc, db, P0, "Faeburrow Elder", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Pemmin's Aura", Some(elder))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Faeburrow Elder").or_else(|| {
                (pool(s) >= 1)
                    .then(|| ab(s, "Pemmin's Aura", has("Untap")))
                    .flatten()
            })
        },
        |s, a| names_card(s, a, "Faeburrow Elder") + chooses_color(a, ManaType::Blue),
    )
}

/// Marwyn "{T}: Add an amount of {G} equal to Marwyn's power" (nine once tapped, under the Sword's
/// "tapped creatures you control get +2/+0") against Sword of the Paruns' "{3}: You may tap or
/// untap equipped creature": six {G} a repetition (CR 608.2h).
fn drive_marwyn_sword(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let marwyn = put(&mut sc, db, P0, "Marwyn, the Nurturer", Zone::Battlefield)?;
    let mut runner = finish(sc);
    set_plus_counters(&mut runner, marwyn, 6)?;
    install(&mut runner, db, "Sword of the Paruns", Some(marwyn))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Marwyn, the Nurturer").or_else(|| {
                (pool(s) >= 3)
                    .then(|| ab(s, "Sword of the Paruns", has("{3}")))
                    .flatten()
            })
        },
        |s, a| {
            names_card(s, a, "Marwyn, the Nurturer")
                + accepts(a)
                + match a {
                    GameAction::ChooseBranch { index } => *index as i32,
                    _ => 0,
                }
        },
    )
}

/// Triskelion "Remove a +1/+1 counter from this creature: It deals 1 damage to any target" under
/// Mikaeus' undying, cast from hand.
pub(crate) fn mikaeus_triskelion_board(db: &CardDatabase) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(
        &mut sc,
        db,
        P0,
        "Mikaeus, the Unhallowed",
        Zone::Battlefield,
    )?;
    put(&mut sc, db, P0, "Triskelion", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Swamp", Zone::Battlefield, 6)?;
    Some(Board {
        runner: finish(sc),
        stop: 40,
        play: |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Triskelion").or_else(|| {
                on_bf(s, "Triskelion")
                    .into_iter()
                    .find(|id| plus_counters(s, *id) > 0)
                    .and_then(|id| ab_id(s, id, nonmana))
            })
        },
        score: |s, a| {
            let counters = on_bf(s, "Triskelion")
                .first()
                .map_or(0, |id| plus_counters(s, *id));
            if counters >= 3 {
                targets_player(a, P1)
            } else {
                names_card(s, a, "Triskelion")
            }
        },
    })
}

fn drive_mikaeus_triskelion(db: &CardDatabase) -> Option<Driven> {
    mikaeus_triskelion_board(db)?.played()
}

/// Sanguine Bond's "Whenever you gain life, target opponent loses that much life" and Exquisite
/// Blood's "Whenever an opponent loses life, you gain that much life" trigger each other with no
/// choice to stop, until P1 has 0 life (CR 704.5a).
fn drive_sanguine_exquisite(db: &CardDatabase) -> Option<Driven> {
    drive_live_drain(db, &["Sanguine Bond", "Exquisite Blood"])
}

/// Marauding Blight-Priest's "Whenever you gain life, each opponent loses 1 life" and Bloodthirsty
/// Conqueror's "Whenever an opponent loses life, you gain that much life" trigger each other with
/// no choice to stop, until P1 has 0 life (CR 704.5a).
fn drive_blight_priest_conqueror(db: &CardDatabase) -> Option<Driven> {
    drive_live_drain(db, &["Marauding Blight-Priest", "Bloodthirsty Conqueror"])
}

/// Niv-Mizzet "{T}: Draw a card" and "Whenever you draw a card, Niv-Mizzet deals 1 damage to any
/// target" at P1, whose Curiosity "Whenever enchanted creature deals damage to an opponent, you may
/// draw a card" draws again: 1 a repetition, P1 at 18, P0's 28-card library outlasting it.
pub(crate) fn firemind_curiosity_board(
    db: &CardDatabase,
    armed: Option<&Response>,
) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    let niv = put(
        &mut sc,
        db,
        P0,
        "Niv-Mizzet, the Firemind",
        Zone::Battlefield,
    )?;
    arm(&mut sc, db, armed)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Curiosity", Some(niv))?;
    Some(Board {
        runner,
        stop: OFFER_STOP,
        play: |s| {
            (idle(s) && untapped(s, "Niv-Mizzet, the Firemind") > 0)
                .then(|| ab(s, "Niv-Mizzet, the Firemind", nonmana))
                .flatten()
        },
        score: |_, a| accepts(a) + targets_player(a, P1),
    })
}

fn drive_firemind_curiosity(db: &CardDatabase) -> Option<Driven> {
    firemind_curiosity_board(db, None)?.played()
}

/// Blasphemous Act "deals 13 damage to each creature" and Repercussion "deals that much damage to
/// that creature's controller" resolve once and repeat nothing.
fn drive_blasphemous_repercussion(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Repercussion", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Blasphemous Act", Zone::Hand)?;
    put(&mut sc, db, P0, "Grizzly Bears", Zone::Battlefield)?;
    put_n(&mut sc, db, P1, "Grizzly Bears", Zone::Battlefield, 2)?;
    put_n(&mut sc, db, P0, "Mountain", Zone::Battlefield, 6)?;
    sc.with_life(P0, 40);
    sc.with_life(P1, 40);
    control(
        finish(sc),
        10,
        |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Blasphemous Act")
        },
        |_, _| 0,
        |s| {
            let in_graveyard = |name: &str| {
                s.players
                    .iter()
                    .flat_map(|player| player.graveyard.iter())
                    .filter(|id| s.objects[id].name == name)
                    .count()
            };
            in_graveyard("Blasphemous Act") == 1 && in_graveyard("Grizzly Bears") == 3
        },
    )
}

/// Chain of Smog "Target player discards two cards. That player may copy this spell and may choose
/// a new target for that copy", aimed at P0's empty hand, each copy firing Professor Onyx's
/// "Magecraft — Whenever you cast or copy an instant or sorcery spell, each opponent loses 2 life".
fn drive_onyx_smog(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Professor Onyx", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Chain of Smog", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Swamp", Zone::Battlefield, 2)?;
    played(finish(sc), 40, cast_chain_of_smog, chain_of_smog_score)
}

/// Chain of Smog's copies aimed at P0's empty hand, each firing Witherbloom Apprentice's
/// "Magecraft — Whenever you cast or copy an instant or sorcery spell, each opponent loses 1 life",
/// declining every precast copy offer.
pub(crate) fn witherbloom_smog_board(db: &CardDatabase) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Witherbloom Apprentice", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Chain of Smog", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Swamp", Zone::Battlefield, 2)?;
    Some(Board {
        runner: finish(sc),
        stop: 40,
        play: cast_chain_of_smog,
        score: |s, a| {
            chain_of_smog_score(s, a)
                + 9 * i32::from(matches!(
                    a,
                    GameAction::PrecastCopyShortcut {
                        response: PrecastCopyShortcutResponse::Decline,
                        ..
                    }
                ))
        },
    })
}

fn drive_witherbloom_smog(db: &CardDatabase) -> Option<Driven> {
    witherbloom_smog_board(db)?.played()
}

fn cast_chain_of_smog(state: &GameState) -> Option<GameAction> {
    if !idle(state) {
        return None;
    }
    cast(state, Zone::Hand, "Chain of Smog")
}

/// Copy each time, targeting P0.
fn chain_of_smog_score(_: &GameState, action: &GameAction) -> i32 {
    accepts(action) * 3
        + targets_player(action, P0) * 2
        + 2 * i32::from(matches!(
            action,
            GameAction::ChooseTarget { target: Some(TargetRef::Player(player)) } if *player == P0
        ))
}

/// Kiki-Jiki "{T}: Create a token that's a copy of target nonlegendary creature you control" on
/// Zealous Conscripts, whose "gain control of target permanent until end of turn. Untap that
/// permanent" untaps Kiki-Jiki: a token a repetition, at no mana.
pub(crate) fn kiki_conscripts_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(
        &mut sc,
        db,
        P0,
        "Kiki-Jiki, Mirror Breaker",
        Zone::Battlefield,
    )?;
    put(&mut sc, db, P0, "Zealous Conscripts", Zone::Battlefield)?;
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            (idle(s) && untapped(s, "Kiki-Jiki, Mirror Breaker") > 0)
                .then(|| ab(s, "Kiki-Jiki, Mirror Breaker", nonmana))
                .flatten()
        },
        score: |s, a| {
            names_card(s, a, "Kiki-Jiki, Mirror Breaker") * 2
                + names_id(a, nontoken(s, "Zealous Conscripts"))
        },
    })
}

fn drive_kiki_conscripts(db: &CardDatabase) -> Option<Driven> {
    kiki_conscripts_board(db, None)?.played()
}

/// Splinter Twin "{T}: Create a token that's a copy of this creature" on Deceiver Exarch, whose
/// "Untap target permanent you control" untaps the original: a token a repetition.
fn drive_twin_exarch(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let exarch = put(&mut sc, db, P0, "Deceiver Exarch", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Splinter Twin", Some(exarch))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            let exarch = nontoken(s, "Deceiver Exarch")?;
            (idle(s) && !s.objects[&exarch].tapped)
                .then(|| ab_id(s, exarch, nonmana))
                .flatten()
        },
        |s, a| {
            if let GameAction::SelectModes { indices } = a {
                return i32::from(indices.as_slice() == [0]);
            }
            names_id(a, nontoken(s, "Deceiver Exarch"))
        },
    )
}

/// Presence of Gond's "{T}: Create a 1/1 green Elf Warrior creature token" on Midnight Guard,
/// whose "Whenever another creature enters, untap this creature" untaps it: a token a repetition.
fn drive_guard_gond(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let guard = put(&mut sc, db, P0, "Midnight Guard", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Presence of Gond", Some(guard))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            (idle(s) && untapped(s, "Midnight Guard") > 0)
                .then(|| ab(s, "Midnight Guard", nonmana))
                .flatten()
        },
        |_, _| 0,
    )
}

/// Ivy Lane Denizen "put a +1/+1 counter on target creature" onto Scurry Oak, whose "Whenever one
/// or more +1/+1 counters are put on this creature, you may create a 1/1 green Squirrel creature
/// token" enters a green creature that triggers Denizen again: a token a repetition.
fn drive_oak_denizen(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Ivy Lane Denizen", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Scurry Oak", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Forest", Zone::Battlefield, 3)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| idle(s).then(|| cast(s, Zone::Hand, "Scurry Oak")).flatten(),
        |s, a| accepts(a) + names_card(s, a, "Scurry Oak"),
    )
}

/// Twinflame on Grizzly Bears held on the stack while Dualcaster Mage's "When this creature enters,
/// copy target instant or sorcery spell" copies it onto each new Dualcaster.
pub(crate) fn dualcaster_twinflame_board(db: &CardDatabase) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Grizzly Bears", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Twinflame", Zone::Hand)?;
    put(&mut sc, db, P0, "Dualcaster Mage", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Mountain", Zone::Battlefield, 5)?;
    Some(Board {
        runner: finish(sc),
        stop: 40,
        play: |s| {
            if !holds_priority(s) {
                return None;
            }
            if s.stack.is_empty() {
                cast(s, Zone::Hand, "Twinflame")
            } else if top_name(s) == Some("Twinflame") {
                cast(s, Zone::Hand, "Dualcaster Mage")
            } else {
                None
            }
        },
        score: |s, a| {
            names_id(a, newest(s, "Dualcaster Mage")) * 4
                + names_card(s, a, "Twinflame") * 2
                + names_card(s, a, "Grizzly Bears")
                + accepts(a)
        },
    })
}

fn drive_dualcaster_twinflame(db: &CardDatabase) -> Option<Driven> {
    dualcaster_twinflame_board(db)?.played()
}

/// Saheeli Rai's "[−2]: Create a token that's a copy of target artifact or creature you control"
/// on Felidar Guardian, whose "you may exile another target permanent you control, then return
/// that card" returns Saheeli as a new object with fresh loyalty (CR 400.7, CR 306.5b).
fn drive_felidar_saheeli(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Felidar Guardian", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Saheeli Rai", Zone::Hand)?;
    for land in ["Island", "Mountain", "Mountain"] {
        put(&mut sc, db, P0, land, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Saheeli Rai")
                .or_else(|| ab(s, "Saheeli Rai", has("Create a token")))
        },
        |s, a| {
            accepts(a)
                + names_id(a, nontoken(s, "Felidar Guardian"))
                + names_card(s, a, "Saheeli Rai") * 2
        },
    )
}

/// Rosie Cotton's "Whenever you create a token, put a +1/+1 counter on target creature you
/// control" onto Basking Broodscale, whose "Whenever one or more +1/+1 counters are put on this
/// creature, you may create a 0/1 colorless Eldrazi Spawn creature token" feeds Rosie again.
fn drive_broodscale_rosie(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Basking Broodscale", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Rosie Cotton of South Lane", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Plains", Zone::Battlefield, 3)?;
    played(
        finish(sc),
        40,
        |s| {
            idle(s)
                .then(|| cast(s, Zone::Hand, "Rosie Cotton of South Lane"))
                .flatten()
        },
        |s, a| accepts(a) + names_card(s, a, "Basking Broodscale"),
    )
}

/// Boromir's "Sacrifice Boromir" under Ratadrabik's "Whenever another legendary creature you
/// control dies, create a token that's a copy of that creature, except it's not legendary":
/// chosen as the Ring-bearer, the token is legendary (CR 701.54c). P0 also has `payoffs`.
pub(crate) fn ratadrabik_boromir_board(
    db: &CardDatabase,
    payoffs: &[&'static str],
) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Ratadrabik of Urborg", Zone::Battlefield)?;
    put(
        &mut sc,
        db,
        P0,
        "Boromir, Warden of the Tower",
        Zone::Battlefield,
    )?;
    for card in payoffs {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    Some(Board {
        runner: finish(sc),
        stop: 60,
        play: |s| {
            let boromir = newest(s, "Boromir, Warden of the Tower")?;
            idle(s)
                .then(|| ab_id(s, boromir, has("Sacrifice")))
                .flatten()
        },
        score: |s, a| {
            names_id(a, newest(s, "Boromir, Warden of the Tower")) + targets_player(a, P1)
        },
    })
}

/// Without a payoff each repetition only replaces one token with the next, so nothing accrues.
fn drive_ratadrabik_boromir(db: &CardDatabase) -> Option<Driven> {
    ratadrabik_boromir_board(db, &[])?.played()
}

/// Opt's draw fires Niv-Mizzet, Parun's "Whenever you draw a card, Niv-Mizzet deals 1 damage to
/// any target" at P1, whose Ophidian Eye "Whenever enchanted creature deals damage to an opponent,
/// you may draw a card" draws again: 1 a repetition, P1 at 18, P0's 28-card library outlasting it.
fn drive_parun_ophidian(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let niv = put(&mut sc, db, P0, "Niv-Mizzet, Parun", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Opt", Zone::Hand)?;
    put(&mut sc, db, P0, "Island", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Ophidian Eye", Some(niv))?;
    played(
        runner,
        OFFER_STOP,
        |s| idle(s).then(|| cast(s, Zone::Hand, "Opt")).flatten(),
        |_, a| accepts(a) + targets_player(a, P1),
    )
}

/// Narset's Reversal "Copy target instant or sorcery spell, then return it to its owner's hand"
/// on Opt, doubled by Twinning Staff's "instead copy it that many times plus an additional time",
/// with Archmage Emeritus' "Magecraft — Whenever you cast or copy an instant or sorcery spell, draw
/// a card".
/// CR 704.5b: of 26 cards each repetition draws two, and what a count leaves on the stack draws
/// eight more (its two triggers, the magecraft of the two Reversals' four copies and the two Opts
/// among them), so nine leave enough and a tenth does not.
pub(crate) fn reversal_staff_emeritus_board(
    db: &CardDatabase,
    armed: Option<&Response>,
) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Twinning Staff", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Archmage Emeritus", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Opt", Zone::Hand)?;
    put(&mut sc, db, P0, "Narset's Reversal", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Island", Zone::Battlefield, 12)?;
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: 40,
        play: |s| {
            if !holds_priority(s) {
                return None;
            }
            if s.stack.is_empty() {
                return cast(s, Zone::Hand, "Opt");
            }
            let staff_ready = untapped(s, "Twinning Staff") > 0;
            match top_name(s) {
                Some("Opt") if staff_ready => cast(s, Zone::Hand, "Narset's Reversal"),
                Some("Narset's Reversal") if s.stack.len() == 2 && staff_ready => {
                    ab(s, "Twinning Staff", nonmana)
                }
                _ => None,
            }
        },
        score: |s, a| {
            let WaitingFor::CopyRetarget { copy_id, .. } = &s.waiting_for else {
                return names_card(s, a, "Narset's Reversal") * 10;
            };
            // Retarget each copy at the newest Reversal that is neither it nor already a target.
            let top = s.stack.last();
            let mut taken: Vec<ObjectId> = top.map(|entry| entry.id).into_iter().collect();
            if let Some(ability) = top.and_then(|entry| entry.ability()) {
                taken.extend(ability.targets.iter().filter_map(|target| match target {
                    TargetRef::Object(id) => Some(*id),
                    TargetRef::Player(_) => None,
                }));
            }
            a.related_object_ids()
                .into_iter()
                .filter(|id| {
                    s.objects
                        .get(id)
                        .is_some_and(|o| o.name == "Narset's Reversal")
                        && id != copy_id
                        && !taken.contains(id)
                })
                .max()
                .map_or(names_card(s, a, "Opt"), |id| 10 + id.0 as i32)
        },
    })
}

fn drive_reversal_staff_emeritus(db: &CardDatabase) -> Option<Driven> {
    reversal_staff_emeritus_board(db, None)?.played()
}

/// Sword of Feast and Famine's "you untap all lands you control" on Grizzly Bears (4/4) pays
/// Aggravated Assault's "{3}{R}{R}: Untap all creatures you control. After this main phase, there
/// is an additional combat phase": 4 a combat, P1 at 12, ⌈12/4⌉ = 3.
fn drive_assault_sword(db: &CardDatabase) -> Option<Driven> {
    assault_sword(db, "Grizzly Bears", 40, OFFER_STOP, |_, _| 0)
}

/// [`drive_assault_sword`] on Braulios of Pheres Band, whose "Whenever Braulios attacks, draw a
/// card, then you may put a land card from your hand onto the battlefield" is accepted each extra
/// combat (CR 500.8), so each repetition puts the card its draw showed (CR 401.2). Read at the
/// sixth postcombat main phase, since Braulios grows with each land it puts and wins before the
/// offer stop.
fn drive_assault_sword_braulios(db: &CardDatabase) -> Option<Driven> {
    assault_sword(db, "Braulios of Pheres Band", 200, 109, |_, a| accepts(a))
}

/// [`drive_charger_umbra_offer`] beside Braulios of Pheres Band, whose land drop resolves between
/// Umbra's untap and Charger's payment, so the action answering it names Charger's carried period
/// (CR 500.8, CR 401.2); read at that action's priority.
fn drive_charger_umbra_braulios(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let charger = put(&mut sc, db, P0, "Hellkite Charger", Zone::Battlefield)?;
    put(
        &mut sc,
        db,
        P0,
        "Braulios of Pheres Band",
        Zone::Battlefield,
    )?;
    put_n(&mut sc, db, P0, "Mountain", Zone::Battlefield, 7)?;
    sc.with_life(P1, 1000);
    let mut runner = finish(sc);
    install(&mut runner, db, "Bear Umbra", Some(charger))?;
    played(
        runner,
        30,
        |s| match &s.waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let has = |at: usize, word: &str| triggers[at].description.contains(word);
                let mut order: Vec<usize> = (0..triggers.len()).collect();
                order.sort_by_key(|&at| (!has(at, "pay"), !has(at, "draw")));
                Some(GameAction::OrderTriggers { order })
            }
            _ => widest_attack(s),
        },
        |_, a| accepts(a),
    )
}

/// Both seats on a standing auto-pass (CR 117.3d) beside Hellkite Charger, Bear Umbra and Braulios
/// of Pheres Band wearing Sword of Feast and Famine, so the action answering Braulios's land drop
/// passes on to Sword's trigger in the damage step, whose change of step rebuilds Charger's carried
/// period (CR 500.8, CR 401.2); read once Charger's next trigger tops the stack.
fn drive_charger_sword_braulios_standing(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let charger = put(&mut sc, db, P0, "Hellkite Charger", Zone::Battlefield)?;
    let braulios = put(
        &mut sc,
        db,
        P0,
        "Braulios of Pheres Band",
        Zone::Battlefield,
    )?;
    put_n(&mut sc, db, P0, "Mountain", Zone::Battlefield, 7)?;
    sc.with_life(P1, 1000);
    let mut runner = finish(sc);
    install(&mut runner, db, "Bear Umbra", Some(charger))?;
    install(&mut runner, db, "Sword of Feast and Famine", Some(braulios))?;
    for seat in [P0, P1] {
        crate::game::engine::select_priority_passing_mode(
            runner.state_mut(),
            seat,
            PriorityPassingMode::AutoPass,
        )
        .ok()?;
    }
    played(runner, 8, charger_sword_standing_play, |_, a| accepts(a))
}

/// Braulios's trigger below Charger's, and P0 back on Standard at the first attack after an Island
/// is down.
fn charger_sword_standing_play(s: &GameState) -> Option<GameAction> {
    match &s.waiting_for {
        WaitingFor::DeclareAttackers { .. }
            if s.priority_passing_mode(P0) == PriorityPassingMode::AutoPass
                && !on_bf(s, "Island").is_empty() =>
        {
            Some(GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::Standard,
                boundary: None,
            })
        }
        WaitingFor::OrderTriggers { triggers, .. } => {
            let has = |at: usize, word: &str| triggers[at].description.contains(word);
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            order.sort_by_key(|&at| (!has(at, "draw"), !has(at, "pay")));
            Some(GameAction::OrderTriggers { order })
        }
        _ => widest_attack(s),
    }
}

/// Aggravated Assault and five Mountains beside `creature` wearing Sword of Feast and Famine, P1 at
/// `life` holding seven Islands; P0 attacks with everything and activates Assault each main phase,
/// read at `stop`.
fn assault_sword(
    db: &CardDatabase,
    creature: &str,
    life: i32,
    stop: usize,
    score: Score,
) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let wearer = put(&mut sc, db, P0, creature, Zone::Battlefield)?;
    put(&mut sc, db, P0, "Aggravated Assault", Zone::Battlefield)?;
    put_n(&mut sc, db, P0, "Mountain", Zone::Battlefield, 5)?;
    put_n(&mut sc, db, P1, "Island", Zone::Hand, 7)?;
    sc.with_life(P1, life);
    let mut runner = finish(sc);
    install(&mut runner, db, "Sword of Feast and Famine", Some(wearer))?;
    played(
        runner,
        stop,
        |s| {
            if let Some(attack) = widest_attack(s) {
                return Some(attack);
            }
            let main = matches!(s.phase, Phase::PreCombatMain | Phase::PostCombatMain)
                && s.active_player == P0;
            (main && idle(s) && untapped(s, "Mountain") >= 5)
                .then(|| ab(s, "Aggravated Assault", nonmana))
                .flatten()
        },
        score,
    )
}

/// Combat Celebrant's "you may exert it as it attacks. When you do, untap all other creatures you
/// control and after this phase, there is an additional combat phase", copied by Helm of the
/// Host's "At the beginning of combat on your turn, create a token that's a copy of equipped
/// creature".
pub(crate) fn celebrant_helm_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    celebrant_helm_board_beside(db, armed, &[])
}

/// [`celebrant_helm_board`] with each of `beside` on P0's battlefield.
pub(crate) fn celebrant_helm_board_beside(
    db: &CardDatabase,
    armed: Option<&Response>,
    beside: &[&str],
) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    let celebrant = put(&mut sc, db, P0, "Combat Celebrant", Zone::Battlefield)?;
    for card in beside {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    sc.with_life(P1, 200);
    arm(&mut sc, db, armed)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Helm of the Host", Some(celebrant))?;
    Some(Board {
        runner,
        stop: 40,
        play: newest_celebrant_attack,
        score: |s, a| match a {
            GameAction::ChooseExert { exert } => i32::from(*exert) * 3,
            _ => names_id(a, newest(s, "Combat Celebrant")) * 2 + accepts(a),
        },
    })
}

fn drive_celebrant_helm(db: &CardDatabase) -> Option<Driven> {
    celebrant_helm_board(db, None)?.played()
}

/// Time Sieve "{T}, Sacrifice five artifacts: Take an extra turn after this one" paid by Thopter
/// Assembly's "create five 1/1 colorless Thopter artifact creature tokens": one draw an extra turn
/// over a 23-card library (CR 504.1, CR 704.5b).
pub(crate) fn sieve_assembly_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    put_n(&mut sc, db, P0, "Island", Zone::Library, 25)?;
    sc.with_library_top(P1, &["Island"; 25]);
    put(&mut sc, db, P0, "Time Sieve", Zone::Battlefield)?;
    put_n(&mut sc, db, P0, "Island", Zone::Battlefield, 6)?;
    put(&mut sc, db, P0, "Thopter Assembly", Zone::Hand)?;
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) || s.active_player != P0 || s.phase != Phase::PreCombatMain {
                return None;
            }
            if in_zone(s, Zone::Hand, "Thopter Assembly").is_some() && untapped(s, "Island") >= 6 {
                return cast(s, Zone::Hand, "Thopter Assembly");
            }
            let thopters = s
                .battlefield
                .iter()
                .filter(|id| s.objects[id].is_token)
                .count();
            (thopters >= 5 && untapped(s, "Time Sieve") > 0)
                .then(|| ab(s, "Time Sieve", nonmana))
                .flatten()
        },
        score: |s, a| match a {
            GameAction::SelectCards { cards }
                if matches!(s.waiting_for, WaitingFor::PayCost { .. }) =>
            {
                cards.iter().filter(|id| s.objects[id].is_token).count() as i32
            }
            _ => 0,
        },
    })
}

fn drive_sieve_assembly(db: &CardDatabase) -> Option<Driven> {
    sieve_assembly_board(db, None)?.played()
}

/// Springheart Nantuko bestowed on Dryad Arbor: its "Landfall — Whenever a land you control
/// enters, you may pay {1}{G} if this permanent is attached to a creature you control. If you do,
/// create a token that's a copy of that creature" copies the Arbor, a land entering again, paid
/// by Lotus Cobra's landfall mana and Tireless Provisioner's Treasure.
pub(crate) fn nantuko_arbor_board(db: &CardDatabase) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Lotus Cobra",
        "Tireless Provisioner",
        "Dryad Arbor",
        "Forest",
        "Forest",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    put(&mut sc, db, P0, "Springheart Nantuko", Zone::Hand)?;
    put(&mut sc, db, P0, "Forest", Zone::Hand)?;
    Some(Board {
        runner: finish(sc),
        stop: 30,
        play: |s| {
            if !idle(s) {
                return None;
            }
            if in_zone(s, Zone::Hand, "Springheart Nantuko").is_some() {
                return tap_for_mana(s, "Forest")
                    .filter(|_| pool(s) < 2)
                    .or_else(|| cast(s, Zone::Hand, "Springheart Nantuko"));
            }
            let forest = in_zone(s, Zone::Hand, "Forest")?;
            Some(GameAction::PlayLand {
                object_id: forest,
                card_id: s.objects[&forest].card_id,
            })
        },
        score: |s, a| {
            // CR 603.3b: Nantuko's trigger goes on the stack first, so its {1}{G} is paid by
            // Cobra's mana and Provisioner's Treasure, which resolve before it.
            if let (
                WaitingFor::OrderTriggers { triggers, .. },
                GameAction::OrderTriggers { order },
            ) = (&s.waiting_for, a)
            {
                return i32::from(
                    order
                        .first()
                        .is_some_and(|&at| triggers[at].source_name == "Springheart Nantuko"),
                );
            }
            i32::from(matches!(
                a,
                GameAction::ChooseAlternativeCast {
                    choice: crate::types::actions::AlternativeCastDecision::Alternative
                }
            )) * 20
                + i32::from(matches!(a, GameAction::ChooseBranch { index: 1 })) * 3
                + names_card(s, a, "Dryad Arbor") * 5
                + accepts(a) * 4
                + chooses_color(a, ManaType::Green)
                + names_card(s, a, "Treasure") * 2
        },
    })
}

fn drive_nantuko_arbor(db: &CardDatabase) -> Option<Driven> {
    nantuko_arbor_board(db)?.played()
}

/// Quirion Ranger "Return a Forest you control to its owner's hand: Untap target creature" returns
/// itself, a Forest under Ashaya's "Nontoken creatures you control are Forest lands", untapping
/// Ashaya; each recast Ranger is a new object (CR 400.7) entering as a land for Lotus Cobra's
/// "Landfall — Whenever a land you control enters, add one mana of any color": +1 a repetition.
pub(crate) fn ashaya_ranger_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(
        &mut sc,
        db,
        P0,
        "Ashaya, Soul of the Wild",
        Zone::Battlefield,
    )?;
    put(&mut sc, db, P0, "Lotus Cobra", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Quirion Ranger", Zone::Hand)?;
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) || s.phase != Phase::PreCombatMain {
                return None;
            }
            if in_zone(s, Zone::Hand, "Quirion Ranger").is_some() {
                if let Some(tap) = tap_for_mana(s, "Ashaya, Soul of the Wild") {
                    return Some(tap);
                }
                return (pool(s) >= 1)
                    .then(|| cast(s, Zone::Hand, "Quirion Ranger"))
                    .flatten();
            }
            // Ashaya's "Nontoken creatures you control are Forest lands" makes the Forest Ranger returns.
            (!on_bf(s, "Ashaya, Soul of the Wild").is_empty())
                .then(|| ab(s, "Quirion Ranger", nonmana))
                .flatten()
        },
        score: |s, a| {
            if matches!(s.waiting_for, WaitingFor::PayCost { .. }) {
                names_card(s, a, "Quirion Ranger") * 5
            } else {
                names_card(s, a, "Quirion Ranger") * 2
                    + names_card(s, a, "Ashaya, Soul of the Wild") * 3
                    + chooses_color(a, ManaType::Green)
            }
        },
    })
}

fn drive_ashaya_ranger(db: &CardDatabase) -> Option<Driven> {
    ashaya_ranger_board(db, None)?.played()
}

/// Wight of the Reliquary "{T}, Sacrifice another creature: Search your library for a land card,
/// put it onto the battlefield tapped" fires Scute Swarm's landfall and Retreat to Coralhelm's
/// "Landfall — ... You may tap or untap target creature", untapping the Wight.
fn drive_scute_coralhelm(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_board(db, &[])?.played()
}

/// [`drive_scute_coralhelm`] over a library of 7 Forests, 7 Islands and 6 Grizzly Bears: the
/// Wight's "a land card" admits the Islands, but each repetition's recorded pick is a Forest.
fn drive_scute_coralhelm_mixed_library(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_board_over(
        db,
        &[],
        &[("Forest", 7), ("Island", 7), ("Grizzly Bears", 6)],
        6,
    )?
    .played()
}

/// CR 733.2a: from one Forest, Scute Swarm's "If you control six or more lands, create a token
/// that's a copy of this creature instead" counts each found Forest toward six, so the read of the
/// found card stays live while the count rises.
fn drive_scute_coralhelm_three_lands(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_three_lands_board(db)?.played()
}

/// [`scute_coralhelm_board_over`] from one Forest, stopped at P0's first priority with three
/// lands.
pub(crate) fn scute_coralhelm_three_lands_board(db: &CardDatabase) -> Option<Board> {
    let mut board = scute_coralhelm_board_over(db, &[], &[("Forest", 20)], 1)?;
    board.stop = 17;
    Some(board)
}

/// CR 733.2a: from two Forests the switch to copies at six lands is a predictable result of the
/// repetitions, not a conditional action.
fn drive_scute_coralhelm_two_lands(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_board_over(db, &[], &[("Forest", 20)], 2)?.played()
}

/// [`drive_scute_coralhelm`] with Courser of Kruphix's "Play with the top card of your library
/// revealed." on P0's side: the searched library's top is shown to every seat (CR 401.5).
fn drive_scute_coralhelm_courser(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_board(db, &[("Courser of Kruphix", P0)])?.played()
}

/// [`drive_scute_coralhelm`] with P1's Aven Mindcensor: "If an opponent would search a library,
/// that player searches the top four cards of that library instead." (CR 701.23f).
fn drive_scute_coralhelm_mindcensor(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_board(db, &[("Aven Mindcensor", P1)])?.played()
}

/// [`drive_scute_coralhelm`] with P0's Icetill Explorer: "Landfall — Whenever a land you control
/// enters, mill a card." (CR 701.17a).
fn drive_scute_coralhelm_icetill(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_board(db, &[("Icetill Explorer", P0)])?.played()
}

fn drive_scute_coralhelm_crab(db: &CardDatabase) -> Option<Driven> {
    scute_coralhelm_crab_board(db)?.played()
}

/// [`scute_coralhelm_board`] with P0's Hedron Crab, its "Landfall — Whenever a land you control
/// enters, target player mills three cards." aimed at P0.
pub(crate) fn scute_coralhelm_crab_board(db: &CardDatabase) -> Option<Board> {
    let mut board = scute_coralhelm_board(db, &[("Hedron Crab", P0)])?;
    board.score = |s, a| match a {
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        } => {
            if *player == P0 {
                1
            } else {
                -1
            }
        }
        _ => scute_coralhelm_score(s, a),
    };
    Some(board)
}

/// [`drive_scute_coralhelm`]'s board with `extra` on the battlefield, each under its seat.
pub(crate) fn scute_coralhelm_board(
    db: &CardDatabase,
    extra: &[(&str, PlayerId)],
) -> Option<Board> {
    scute_coralhelm_board_over(db, extra, &[("Forest", 20)], 6)
}

/// [`scute_coralhelm_board`] over P0's `library`, each card that many times, with `lands` Forests
/// on P0's battlefield.
pub(crate) fn scute_coralhelm_board_over(
    db: &CardDatabase,
    extra: &[(&str, PlayerId)],
    library: &[(&str, usize)],
    lands: usize,
) -> Option<Board> {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    for (card, count) in library {
        put_n(&mut sc, db, P0, card, Zone::Library, *count)?;
    }
    put_n(&mut sc, db, P1, "Island", Zone::Library, 30)?;
    for card in [
        "Scute Swarm",
        "Retreat to Coralhelm",
        "Wight of the Reliquary",
        "Grizzly Bears",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    for (card, seat) in extra {
        put(&mut sc, db, *seat, card, Zone::Battlefield)?;
    }
    put_n(&mut sc, db, P0, "Forest", Zone::Battlefield, lands)?;
    Some(Board {
        runner: finish(sc),
        stop: 40,
        play: |s| {
            (idle(s) && untapped(s, "Wight of the Reliquary") > 0)
                .then(|| ab(s, "Wight of the Reliquary", nonmana))
                .flatten()
        },
        score: scute_coralhelm_score,
    })
}

/// [`scute_coralhelm_board`]'s answers: Retreat to Coralhelm untaps the Wight, the Wight's cost
/// sacrifices a token first, and its search finds a Forest.
fn scute_coralhelm_score(s: &GameState, a: &GameAction) -> i32 {
    match a {
        GameAction::SelectModes { indices } => i32::from(indices.as_slice() == [0]),
        GameAction::ChooseBranch { index } => i32::from(*index == 1),
        GameAction::SelectCards { cards }
            if matches!(s.waiting_for, WaitingFor::PayCost { .. }) =>
        {
            cards
                .iter()
                .map(|id| {
                    if s.objects[id].is_token {
                        3
                    } else if s.objects[id].name == "Grizzly Bears" {
                        2
                    } else {
                        -5
                    }
                })
                .sum()
        }
        _ => {
            names_card(s, a, "Wight of the Reliquary") * 3 + names_card(s, a, "Forest") + accepts(a)
        }
    }
}

/// Animate Dead returning Worldgorger Dragon, whose "When this creature enters, exile all other
/// permanents you control. When this creature leaves the battlefield, return the exiled cards"
/// returns Animate Dead to do it again; P0 taps each Swamp for mana while the enters trigger waits.
fn drive_worldgorger_animate(db: &CardDatabase) -> Option<Driven> {
    worldgorger_animate_board(db)?.played()
}

/// [`drive_worldgorger_animate`]'s board, built and not yet played.
pub(crate) fn worldgorger_animate_board(db: &CardDatabase) -> Option<Board> {
    Some(Board {
        runner: finish(worldgorger_board(db)?),
        stop: 40,
        play: |s| {
            if !holds_priority(s) {
                return None;
            }
            if !s.stack.is_empty() {
                return tap_for_mana(s, "Swamp");
            }
            cast(s, Zone::Hand, "Animate Dead")
        },
        score: worldgorger_score,
    })
}

/// Worldgorger Dragon in P0's graveyard, Animate Dead in hand and two Swamps.
fn worldgorger_board(db: &CardDatabase) -> Option<GameScenario> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Worldgorger Dragon", Zone::Graveyard)?;
    put(&mut sc, db, P0, "Animate Dead", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Swamp", Zone::Battlefield, 2)?;
    Some(sc)
}

/// Animate Dead returns Worldgorger Dragon each time it enters.
fn worldgorger_score(state: &GameState, action: &GameAction) -> i32 {
    names_card(state, action, "Worldgorger Dragon") * 2 + accepts(action)
}

/// Animate Dead cast on Worldgorger Dragon and no play after: every action of the loop is
/// mandatory.
fn drive_worldgorger_mandatory(db: &CardDatabase) -> Option<Driven> {
    played(
        finish(worldgorger_board(db)?),
        40,
        |s| {
            idle(s)
                .then(|| cast(s, Zone::Hand, "Animate Dead"))
                .flatten()
        },
        worldgorger_score,
    )
}

/// Tidespout Tyrant "Whenever you cast a spell, return target permanent to its owner's hand"
/// bounces Sol Ring ("{T}: Add {C}{C}", cast for {1}) and Ornithopter ({0}) in turn: +{C}.
pub(crate) fn tyrant_sol_ring_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Tidespout Tyrant", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Sol Ring", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Ornithopter", Zone::Hand)?;
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) {
                return None;
            }
            tap_for_mana(s, "Sol Ring")
                .or_else(|| cast(s, Zone::Hand, "Ornithopter"))
                .or_else(|| {
                    (pool(s) >= 1)
                        .then(|| cast(s, Zone::Hand, "Sol Ring"))
                        .flatten()
                })
        },
        score: |s, a| {
            names_card(s, a, "Sol Ring") * 2 + names_card(s, a, "Ornithopter") * 2
                - names_card(s, a, "Tidespout Tyrant") * 5
        },
    })
}

fn drive_tyrant_sol_ring(db: &CardDatabase) -> Option<Driven> {
    tyrant_sol_ring_board(db, None)?.played()
}

/// Sensei's Divining Top "{T}: Draw a card, then put this artifact on top of its owner's library",
/// recast off the top under Bolas's Citadel, each cast gaining Aetherflux Reservoir's "1 life for
/// each spell you've cast this turn".
fn drive_aetherflux_citadel(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Aetherflux Reservoir",
        "Bolas's Citadel",
        "Sensei's Divining Top",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        40,
        |s| {
            if !idle(s) {
                return None;
            }
            untapped_ids(s, "Sensei's Divining Top")
                .first()
                .and_then(|id| ab_id(s, *id, has("Draw")))
                .or_else(|| {
                    let top = *s.players[0].library.front()?;
                    (s.objects[&top].name == "Sensei's Divining Top").then(|| cast_id(s, top))
                })
        },
        |_, _| 0,
    )
}

/// Abdel Adrian's "exile any number of other nonland permanents you control until Abdel Adrian
/// leaves the battlefield" taking Restoration Angel, then Ephemerate on Abdel.
fn drive_abdel_restoration(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Restoration Angel", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Abdel Adrian, Gorion's Ward", Zone::Hand)?;
    put(&mut sc, db, P0, "Ephemerate", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Plains", Zone::Battlefield, 6)?;
    played(
        finish(sc),
        20,
        |s| {
            if let WaitingFor::EffectZoneChoice { cards, .. } = &s.waiting_for {
                let angels: Vec<ObjectId> = cards
                    .iter()
                    .copied()
                    .filter(|id| s.objects[id].name == "Restoration Angel")
                    .collect();
                return (!angels.is_empty()).then_some(GameAction::SelectCards { cards: angels });
            }
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Abdel Adrian, Gorion's Ward").or_else(|| {
                (!on_bf(s, "Abdel Adrian, Gorion's Ward").is_empty())
                    .then(|| cast(s, Zone::Hand, "Ephemerate"))
                    .flatten()
            })
        },
        |s, a| {
            // CR 603.3b: Abdel's trigger goes on top, so it exiles the Angel before the Angel's
            // trigger blinks Abdel.
            if let (
                WaitingFor::OrderTriggers { triggers, .. },
                GameAction::OrderTriggers { order },
            ) = (&s.waiting_for, a)
            {
                return i32::from(
                    order
                        .first()
                        .is_some_and(|&at| triggers[at].source_name == "Restoration Angel"),
                );
            }
            names_card(s, a, "Restoration Angel") * 2
                + names_card(s, a, "Abdel Adrian, Gorion's Ward") * 2
                + accepts(a)
        },
    )
}

/// Lion's Eye Diamond "Add three mana of any one color" escaped by Underworld Breach ("Each nonland
/// card in your graveyard has escape") and Brain Freeze's "Target player mills three cards" with
/// storm, over twelve Islands in the graveyard.
fn drive_breach_diamond(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 40)?;
    put(&mut sc, db, P0, "Underworld Breach", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Lion's Eye Diamond", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Brain Freeze", Zone::Graveyard)?;
    put_n(&mut sc, db, P0, "Island", Zone::Graveyard, 12)?;
    played(
        finish(sc),
        40,
        |s| {
            if !idle(s) {
                return None;
            }
            if pool(s) >= 2 {
                if let Some(freeze) = cast(s, Zone::Graveyard, "Brain Freeze") {
                    return Some(freeze);
                }
            }
            on_bf(s, "Lion's Eye Diamond")
                .first()
                .and_then(|id| ab_id(s, *id, is_mana))
                .or_else(|| cast(s, Zone::Graveyard, "Lion's Eye Diamond"))
        },
        |s, a| {
            // Mill P0 to refuel the escape costs, otherwise P1.
            let target = if s.players[0].graveyard.len() < 12 {
                P0
            } else {
                P1
            };
            names_card(s, a, "Island")
                + targets_player(a, target) * 3
                + chooses_color(a, ManaType::Blue)
        },
    )
}

/// Viscera Seer "Sacrifice a creature" alternating Karmic Guide's "When this creature enters,
/// return target creature card from your graveyard to the battlefield" and Reveillark's "When this
/// creature leaves the battlefield, return up to two target creature cards with power 2 or less",
/// two deaths a loop for Blood Artist's "target player loses 1 life": 2 a loop, ⌈17/2⌉ = 9.
pub(crate) fn guide_reveillark_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    for card in ["Karmic Guide", "Reveillark", "Viscera Seer", "Blood Artist"] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| idle(s).then(|| ab(s, "Viscera Seer", nonmana)).flatten(),
        score: |s, a| {
            if let GameAction::SelectCards { .. } = a {
                return if on_bf(s, "Karmic Guide").is_empty() {
                    names_card(s, a, "Reveillark")
                } else {
                    names_card(s, a, "Karmic Guide")
                };
            }
            names_card(s, a, "Karmic Guide")
                + names_card(s, a, "Reveillark")
                + targets_player(a, P1) * 5
        },
    })
}

fn drive_guide_reveillark(db: &CardDatabase) -> Option<Driven> {
    guide_reveillark_board(db, None)?.played()
}

/// Warren Soultrader "Pay 1 life, Sacrifice another creature: Create a Treasure token", Academy
/// Manufactor's "instead create one of each", Chatterfang's Squirrels as fodder: P0 declines the
/// first offer, one activation a repetition from 18 life, so 17 keep P0 at 1 (CR 704.5a), and plays
/// the Food period after it.
fn drive_chatterfang_soultrader(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Chatterfang, Squirrel General",
        "Warren Soultrader",
        "Academy Manufactor",
        "Grizzly Bears",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    let mut runner = finish(sc);
    let answer = scored(
        |s| {
            if !idle(s) {
                return None;
            }
            let treasures = untapped(s, "Treasure");
            let food = on_bf(s, "Food");
            if pool(s) >= 2 && !food.is_empty() {
                return ab_id(s, food[0], nonmana);
            }
            if !food.is_empty() && (treasures >= 2 || (treasures >= 1 && pool(s) == 1)) {
                return tap_for_mana(s, "Treasure");
            }
            ab(s, "Warren Soultrader", nonmana)
        },
        |s, a| {
            let squirrel = a
                .related_object_ids()
                .iter()
                .any(|id| s.objects.get(id).is_some_and(|o| o.name == "Squirrel"));
            i32::from(squirrel) * 3 + names_card(s, a, "Grizzly Bears") * 2
        },
    );
    match answer_to_offer(&mut runner, OFFER_STOP, &answer).ok()? {
        Driven::Offered {
            count: IterationCount::Fixed(17),
            ..
        } => {}
        other @ (Driven::Offered { .. }
        | Driven::Refused(_)
        | Driven::NoSpanNamed
        | Driven::Resolved
        | Driven::GameOver { .. }
        | Driven::SpanConfirmed) => return Some(other),
    }
    runner.act(GameAction::DeclineShortcut).ok()?;
    answer_to_offer(&mut runner, 40, &answer).ok()
}

/// Ashnod's Altar "Sacrifice a creature: Add {C}{C}" and Cathodion's "When this creature dies, add
/// {C}{C}{C}" pay Nim Deathmantle's "you may pay {4}. If you do, return that card to the
/// battlefield": five against four, +{C}.
fn drive_nim_cathodion(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in ["Ashnod's Altar", "Nim Deathmantle", "Cathodion"] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            (idle(s) && !on_bf(s, "Cathodion").is_empty())
                .then(|| ab(s, "Ashnod's Altar", is_mana))
                .flatten()
        },
        |s, a| {
            if let GameAction::OrderTriggers { order } = a {
                return i32::from(order.first() == Some(&0));
            }
            names_card(s, a, "Cathodion") * 2 + accepts(a)
        },
    )
}

/// Thopter Foundry "{1}, Sacrifice a nontoken artifact: Create a 1/1 blue Thopter artifact creature
/// token with flying. You gain 1 life" sacrificing Sword of the Meek, which "Whenever a 1/1
/// creature you control enters, you may return this card from your graveyard to the battlefield",
/// and Krark-Clan Ironworks "Sacrifice an artifact: Add {C}{C}" sacrificing the Thopter: two
/// against one, +{C} and +1 life.
fn drive_foundry_ironworks(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Thopter Foundry",
        "Sword of the Meek",
        "Krark-Clan Ironworks",
        "Island",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            if !on_bf(s, "Sword of the Meek").is_empty() && pool(s) >= 1 {
                return ab(s, "Thopter Foundry", nonmana);
            }
            tap_for_mana(s, "Island").or_else(|| {
                (!on_bf(s, "Thopter").is_empty())
                    .then(|| ab(s, "Krark-Clan Ironworks", is_mana))
                    .flatten()
            })
        },
        |s, a| {
            if let GameAction::SelectCards { .. } = a {
                // Foundry sacrifices the Sword; the Ironworks a Thopter.
                let sword = !on_bf(s, "Sword of the Meek").is_empty();
                return if sword && on_bf(s, "Thopter").is_empty() {
                    names_card(s, a, "Sword of the Meek")
                } else {
                    names_card(s, a, "Thopter")
                };
            }
            names_card(s, a, "Sword of the Meek") + names_card(s, a, "Thopter") + accepts(a)
        },
    )
}

/// Spike Feeder "Remove a +1/+1 counter from this creature: You gain 2 life" and Archangel of
/// Thune's "Whenever you gain life, put a +1/+1 counter on each creature you control" returning it:
/// +2 life a repetition.
pub(crate) fn spike_archangel_board(db: &CardDatabase, armed: Option<&Response>) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    let spike = put(&mut sc, db, P0, "Spike Feeder", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Archangel of Thune", Zone::Battlefield)?;
    arm(&mut sc, db, armed)?;
    let mut runner = finish(sc);
    if plus_counters(runner.state(), spike) == 0 {
        set_plus_counters(&mut runner, spike, 2)?;
    }
    Some(Board {
        runner,
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) {
                return None;
            }
            on_bf(s, "Spike Feeder")
                .into_iter()
                .find(|id| plus_counters(s, *id) > 0)
                .and_then(|id| ab_id(s, id, has("gain 2 life")))
        },
        score: |s, a| names_card(s, a, "Spike Feeder"),
    })
}

fn drive_spike_archangel(db: &CardDatabase) -> Option<Driven> {
    spike_archangel_board(db, None)?.played()
}

/// Squirrel Nest's "{T}: Create a 1/1 green Squirrel creature token" on a Forest, untapped by
/// Earthcraft's "Tap an untapped creature you control: Untap target basic land" tapping each new
/// Squirrel: a token a repetition, at no mana.
fn drive_earthcraft_nest(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    let forest = put(&mut sc, db, P0, "Forest", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Earthcraft", Zone::Battlefield)?;
    let mut runner = finish(sc);
    install(&mut runner, db, "Squirrel Nest", Some(forest))?;
    played(
        runner,
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            untapped_ids(s, "Forest")
                .first()
                .and_then(|id| ab_id(s, *id, nonmana))
                .or_else(|| {
                    (untapped(s, "Squirrel") > 0)
                        .then(|| ab(s, "Earthcraft", nonmana))
                        .flatten()
                })
        },
        |s, a| names_card(s, a, "Forest") * 2 + names_card(s, a, "Squirrel"),
    )
}

/// Grindstone "{3}, {T}: Target player mills two cards. If two cards that share a color were milled
/// this way, repeat this process" under Painter's Servant ("All cards that aren't on the
/// battlefield, spells, and permanents are the chosen color") mills P1's library in one
/// activation that repeats nothing a player chooses.
fn drive_grindstone_painter(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Grindstone", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Painter's Servant", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 5)?;
    control(
        finish(sc),
        8,
        |s| {
            if !idle(s) {
                return None;
            }
            if in_zone(s, Zone::Hand, "Painter's Servant").is_some() {
                return cast(s, Zone::Hand, "Painter's Servant");
            }
            (untapped(s, "Grindstone") > 0 && !s.players[1].library.is_empty())
                .then(|| ab(s, "Grindstone", nonmana))
                .flatten()
        },
        |_, a| targets_player(a, P1) * 3,
        |s| s.players[1].library.is_empty(),
    )
}

/// Every counter on `id`.
fn counters_on(state: &GameState, id: ObjectId) -> u32 {
    state.objects[&id].counters(Reader::Outside).values().sum()
}

/// Spawning Pit "Sacrifice a creature: Put a charge counter on this artifact" and "{1}, Remove two
/// charge counters from this artifact: Create a 2/2 colorless Spawn artifact creature token", with
/// Doubling Season's "it puts twice that many of those counters" and "it creates twice that many of
/// those tokens instead" (CR 614.1a) and Pitiless Plunderer's "Whenever another creature you
/// control dies, create a Treasure token" paying the {1}: two Spawns for one, +1 Spawn and +1
/// Treasure a repetition, Grizzly Bears the first sacrifice.
fn drive_plunderer_pit_season(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Pitiless Plunderer",
        "Spawning Pit",
        "Doubling Season",
        "Grizzly Bears",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            let pit = *on_bf(s, "Spawning Pit").first()?;
            if counters_on(s, pit) < 2 {
                return ab_id(s, pit, has("Sacrifice a creature"));
            }
            if pool(s) >= 1 {
                return ab_id(s, pit, has("Remove two"));
            }
            ab(s, "Treasure", is_mana)
        },
        |s, a| {
            if let GameAction::SelectCards { .. } = a {
                return names_card(s, a, "Spawn") * 2 + names_card(s, a, "Grizzly Bears");
            }
            accepts(a)
        },
    )
}

/// Selvala "{G}, {T}: Add X mana in any combination of colors, where X is the greatest power among
/// creatures you control" (Ghalta, 12), Chulane's "{3}, {T}: Return target creature you control to
/// its owner's hand" on Village Bell-Ringer, recast for {2}{W} under Chulane's "Whenever you cast a
/// creature spell, draw a card, then you may put a land card from your hand onto the battlefield",
/// and Bell-Ringer's "When this creature enters, untap all creatures you control": +5 mana and a
/// card a repetition, P0's 30-card library less the repetition before the offer, 29 (CR 121.4,
/// CR 704.5b).
fn drive_chulane_selvala_bell_ringer(db: &CardDatabase) -> Option<Driven> {
    // Declines Chulane's land drop, which would grow the battlefield every repetition.
    chulane_selvala_bell_ringer(db, |s, a| {
        names_card(s, a, "Village Bell-Ringer") * 2 - accepts(a)
    })
}

/// [`drive_chulane_selvala_bell_ringer`]'s board with Chulane's land drop accepted: the hand is
/// empty, so the accept puts the drawn card only when it is a land (CR 121.1, CR 733.2a).
fn drive_chulane_selvala_bell_ringer_accepted(db: &CardDatabase) -> Option<Driven> {
    chulane_selvala_bell_ringer(db, |s, a| {
        names_card(s, a, "Village Bell-Ringer") * 2 + accepts(a)
    })
}

/// [`drive_chulane_selvala_bell_ringer`]'s board played under `score`.
fn chulane_selvala_bell_ringer(db: &CardDatabase, score: Score) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Chulane, Teller of Tales",
        "Selvala, Heart of the Wilds",
        "Village Bell-Ringer",
        "Ghalta, Primal Hunger",
        "Forest",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            // A third White keeps {2}{W} payable, since generic costs spend the scarcer color
            // first.
            if let WaitingFor::ChooseManaColor {
                choice: ManaChoicePrompt::AnyCombination { count, .. },
                ..
            } = &s.waiting_for
            {
                let white = *count / 3;
                let mut colors = vec![ManaType::White; white];
                colors.extend(std::iter::repeat_n(ManaType::Green, *count - white));
                return Some(GameAction::ChooseManaColor {
                    choice: ManaChoice::Combination(colors),
                    count: 1,
                });
            }
            if !idle(s) {
                return None;
            }
            if untapped(s, "Selvala, Heart of the Wilds") > 0 {
                if pool(s) == 0 {
                    if let Some(forest) = tap_for_mana(s, "Forest") {
                        return Some(forest);
                    }
                }
                return ab(s, "Selvala, Heart of the Wilds", is_mana);
            }
            if in_zone(s, Zone::Hand, "Village Bell-Ringer").is_some() && pool(s) >= 3 {
                return cast(s, Zone::Hand, "Village Bell-Ringer");
            }
            (untapped(s, "Chulane, Teller of Tales") > 0
                && !on_bf(s, "Village Bell-Ringer").is_empty()
                && pool(s) >= 3)
                .then(|| ab(s, "Chulane, Teller of Tales", nonmana))
                .flatten()
        },
        score,
    )
}

/// Carrion Feeder "Sacrifice a creature: Put a +1/+1 counter on this creature" sacrifices Abdel
/// Adrian, whose "exile any number of other nonland permanents you control until Abdel Adrian
/// leaves the battlefield" returns Karmic Guide; Guide's "When this creature enters, return target
/// creature card from your graveyard to the battlefield" returns Abdel, who exiles Guide again and
/// "Create a 1/1 white Soldier creature token for each permanent exiled this way": +1 counter and
/// +1 Soldier a repetition.
fn drive_feeder_guide_abdel(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Carrion Feeder", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Karmic Guide", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Abdel Adrian, Gorion's Ward", Zone::Hand)?;
    put_n(&mut sc, db, P0, "Plains", Zone::Battlefield, 5)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if let WaitingFor::EffectZoneChoice { cards, .. } = &s.waiting_for {
                let guides: Vec<ObjectId> = cards
                    .iter()
                    .copied()
                    .filter(|id| s.objects[id].name == "Karmic Guide")
                    .collect();
                return (!guides.is_empty()).then_some(GameAction::SelectCards { cards: guides });
            }
            if !idle(s) {
                return None;
            }
            cast(s, Zone::Hand, "Abdel Adrian, Gorion's Ward").or_else(|| {
                (!on_bf(s, "Abdel Adrian, Gorion's Ward").is_empty()
                    && on_bf(s, "Karmic Guide").is_empty())
                .then(|| ab(s, "Carrion Feeder", nonmana))
                .flatten()
            })
        },
        |s, a| {
            if let GameAction::OrderTriggers { order } = a {
                return i32::from(order.first() == Some(&0));
            }
            names_card(s, a, "Abdel Adrian, Gorion's Ward") * 2
                + names_card(s, a, "Karmic Guide")
                + accepts(a)
        },
    )
}

/// Offers the Krenko driver declines while searching for one naming `CombatPhases`; each repetition
/// offers the token-sacrifice sub-span, so no capped offer names it.
const KRENKO_DECLINES: usize = 30;

/// CR 500.8: Krenko "{T}: Create X 1/1 red Goblin creature tokens, where X is the number of Goblins
/// you control" with five Goblins, Phyrexian Altar's "Sacrifice a creature: Add one mana of any
/// color" on the tokens, and Aggravated Assault's "{3}{R}{R}: Untap all creatures you control.
/// After this main phase, there is an additional combat phase followed by an additional main
/// phase": one main phase and one unattacked combat a repetition. Each repetition instead offers
/// the token-sacrifice sub-span (CR 733.2a), first at three: five Goblins make five tokens, two are
/// sacrificed before the offer. P0 declines each, none of [`KRENKO_DECLINES`] such offers names
/// `CombatPhases`, and the driver returns the first.
fn drive_krenko_assault_altar(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in ["Krenko, Mob Boss", "Aggravated Assault", "Phyrexian Altar"] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    put_n(&mut sc, db, P0, "Goblin Piker", Zone::Battlefield, 4)?;
    let mut runner = finish(sc);
    let answer = scored(
        |s| {
            let main = matches!(s.phase, Phase::PreCombatMain | Phase::PostCombatMain)
                && s.active_player == P0;
            if !(main && idle(s)) || !s.extra_phases.is_empty() {
                return None;
            }
            if untapped(s, "Krenko, Mob Boss") > 0 {
                return ab(s, "Krenko, Mob Boss", nonmana);
            }
            if pool(s) >= 5 {
                return ab(s, "Aggravated Assault", nonmana);
            }
            (!on_bf(s, "Goblin").is_empty())
                .then(|| ab(s, "Phyrexian Altar", is_mana))
                .flatten()
        },
        |s, a| names_card(s, a, "Goblin") * 2 + chooses_color(a, ManaType::Red),
    );
    let mut first = None;
    for _ in 0..KRENKO_DECLINES {
        let reading = answer_to_offer(&mut runner, OFFER_STOP, &answer).ok()?;
        match &reading {
            Driven::Offered { certificate, .. }
                if !certificate.unbounded.contains(&ResourceAxis::CombatPhases) =>
            {
                first.get_or_insert(reading);
                runner.act(GameAction::DeclineShortcut).ok()?;
            }
            Driven::Offered { .. }
            | Driven::Refused(_)
            | Driven::NoSpanNamed
            | Driven::SpanConfirmed
            | Driven::Resolved
            | Driven::GameOver { .. } => return Some(reading),
        }
    }
    first
}

/// Phyrexian Altar's "Sacrifice a creature: Add one mana of any color" sacrifices Palinchron for {B},
/// Kenrith's "{4}{B}: Put target creature card from a graveyard onto the battlefield under its
/// owner's control" returns it, and Palinchron's "When this creature enters, untap up to seven
/// lands" untaps the seven Swamps: +{B}{B}{B} a repetition.
fn drive_kenrith_altar_palinchron(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Kenrith, the Returned King",
        "Phyrexian Altar",
        "Palinchron",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    put_n(&mut sc, db, P0, "Swamp", Zone::Battlefield, 7)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            if let Some(tap) = tap_for_mana(s, "Swamp") {
                return Some(tap);
            }
            if !on_bf(s, "Palinchron").is_empty() {
                return ab(s, "Phyrexian Altar", is_mana);
            }
            (pool(s) >= 5)
                .then(|| {
                    ab(
                        s,
                        "Kenrith, the Returned King",
                        has("graveyard onto the battlefield"),
                    )
                })
                .flatten()
        },
        |s, a| {
            names_card(s, a, "Palinchron") * 2
                + names_card(s, a, "Swamp")
                + chooses_color(a, ManaType::Black)
                + accepts(a)
        },
    )
}

/// Slimefoot's "{4}: Create a 1/1 green Saproling creature token", doubled by Anointed Procession's
/// "it creates twice that many of those tokens instead" (CR 614.1a), Ashnod's Altar's "Sacrifice a
/// creature: Add {C}{C}" on both, and Slimefoot's "Whenever a Saproling you control dies, Slimefoot
/// deals 1 damage to each opponent and you gain 1 life" (CR 120.3a): mana even, 2 a repetition, P1
/// at 18 after the repetition before the offer, ⌈18/2⌉ = 9 (CR 704.5a).
fn drive_slimefoot_altar_procession(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Slimefoot, the Stowaway",
        "Ashnod's Altar",
        "Anointed Procession",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 4)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            if !on_bf(s, "Saproling").is_empty() {
                return ab(s, "Ashnod's Altar", is_mana);
            }
            if pool(s) >= 4 {
                return ab(s, "Slimefoot, the Stowaway", nonmana);
            }
            tap_for_mana(s, "Wastes")
        },
        |s, a| names_card(s, a, "Saproling") * 2 + targets_player(a, P1),
    )
}

/// Kiki-Jiki's "{T}: Create a token that's a copy of target nonlegendary creature you control,
/// except it has haste. Sacrifice it at the beginning of the next end step" on Su-Chi, Altar of
/// Dementia's "Sacrifice a creature: Target player mills cards equal to the sacrificed creature's
/// power" on the token (CR 701.17a), Su-Chi's "When this creature dies, add {C}{C}{C}{C}", and
/// Emiel's "{3}: Exile another target creature you control, then return it to the battlefield under
/// its owner's control" on Kiki-Jiki: +{C} and four cards of P1's a repetition, each token's
/// end-step sacrifice outliving the token (CR 603.7c). P1's library is 30 `p1_library` cards and
/// `p1_permanents` are on P1's battlefield.
pub(crate) fn emiel_kiki_dementia_board(
    db: &CardDatabase,
    p1_library: &'static str,
    p1_permanents: &[&'static str],
) -> Option<Board> {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    put_n(&mut sc, db, P0, "Island", Zone::Library, 30)?;
    put_n(&mut sc, db, P1, p1_library, Zone::Library, 30)?;
    for card in [
        "Emiel the Blessed",
        "Su-Chi",
        "Kiki-Jiki, Mirror Breaker",
        "Altar of Dementia",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    for card in p1_permanents {
        put(&mut sc, db, P1, card, Zone::Battlefield)?;
    }
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            if !idle(s) {
                return None;
            }
            if untapped(s, "Kiki-Jiki, Mirror Breaker") > 0 {
                return ab(s, "Kiki-Jiki, Mirror Breaker", nonmana);
            }
            if on_bf(s, "Su-Chi").iter().any(|id| s.objects[id].is_token) {
                return ab(s, "Altar of Dementia", nonmana);
            }
            (pool(s) >= 3)
                .then(|| ab(s, "Emiel the Blessed", nonmana))
                .flatten()
        },
        score: |s, a| {
            if let GameAction::SelectCards { cards } = a {
                return cards
                    .iter()
                    .filter(|id| s.objects.get(id).is_some_and(|o| o.is_token))
                    .count() as i32;
            }
            names_id(a, nontoken(s, "Su-Chi"))
                + names_card(s, a, "Kiki-Jiki, Mirror Breaker") * 2
                + targets_player(a, P1) * 3
                - accepts(a)
        },
    })
}

/// Vedalken Orrery's "You may cast spells as though they had flash" and Omniscience's "You may
/// cast spells from your hand without paying their mana costs" cast Shrieking Drake free at any
/// priority, whose "When this creature enters, return a creature you control to its owner's hand"
/// returns itself, under `attendants` Soul's Attendants ("Whenever another creature enters, you
/// may gain 1 life"). Drake is cast while the stack holds at most one entry per Attendant, with its
/// trigger put on the stack last (CR 603.3b).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn drake_attendants_board(db: &CardDatabase, attendants: usize) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    put(&mut sc, db, P0, "Vedalken Orrery", Zone::Battlefield)?;
    put_n(
        &mut sc,
        db,
        P0,
        "Soul's Attendant",
        Zone::Battlefield,
        attendants,
    )?;
    put(&mut sc, db, P0, "Omniscience", Zone::Battlefield)?;
    put(&mut sc, db, P0, "Shrieking Drake", Zone::Hand)?;
    Some(Board {
        runner: finish(sc),
        stop: 200,
        play: |s| match &s.waiting_for {
            WaitingFor::EffectZoneChoice { cards, .. } => {
                let drakes: Vec<ObjectId> = cards
                    .iter()
                    .copied()
                    .filter(|id| s.objects[id].name == "Shrieking Drake")
                    .collect();
                (!drakes.is_empty()).then_some(GameAction::SelectCards { cards: drakes })
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let (drake, others): (Vec<usize>, Vec<usize>) = (0..triggers.len())
                    .partition(|&at| triggers[at].source_name == "Shrieking Drake");
                Some(GameAction::OrderTriggers {
                    order: others.into_iter().chain(drake).collect(),
                })
            }
            _ if holds_priority(s) && s.stack.len() <= on_bf(s, "Soul's Attendant").len() => {
                cast(s, Zone::Hand, "Shrieking Drake")
            }
            _ => None,
        },
        score: |s, a| accepts(a) * 4 + names_card(s, a, "Shrieking Drake") * 2,
    })
}

fn drive_emiel_suchi_kiki_dementia(db: &CardDatabase) -> Option<Driven> {
    emiel_kiki_dementia_board(db, "Island", &[])?.played()
}

/// Eldrazi Displacer's "{2}{C}: Exile another target creature, then return it to the battlefield
/// tapped under its owner's control" on Breya, whose "When Breya enters, create two 1/1 blue
/// Thopter artifact creature tokens with flying" feeds Krark-Clan Ironworks' "Sacrifice an
/// artifact: Add {C}{C}": four against three, +{C} a repetition.
fn drive_breya_displacer_ironworks(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Breya, Etherium Shaper",
        "Eldrazi Displacer",
        "Krark-Clan Ironworks",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 3)?;
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            if !on_bf(s, "Thopter").is_empty() {
                return ab(s, "Krark-Clan Ironworks", is_mana);
            }
            if pool(s) >= 3 {
                return ab(s, "Eldrazi Displacer", nonmana);
            }
            tap_for_mana(s, "Wastes")
        },
        |s, a| names_card(s, a, "Thopter") * 2 + names_card(s, a, "Breya, Etherium Shaper"),
    )
}

/// Goblin Bombardment's "Sacrifice a creature: This enchantment deals 1 damage to any target"
/// sacrifices Gravecrawler at P1 (CR 120.3a), Pitiless Plunderer's "Whenever another creature you
/// control dies, create a Treasure token" pays its {B}, and Gravecrawler's "You may cast this card
/// from your graveyard as long as you control a Zombie" with Walking Corpse the Zombie: 1 a
/// repetition, P1 at 19 after the repetition before the offer (CR 704.5a).
fn drive_gravecrawler_plunderer_bombardment(db: &CardDatabase) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Gravecrawler",
        "Pitiless Plunderer",
        "Goblin Bombardment",
        "Walking Corpse",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    played(
        finish(sc),
        OFFER_STOP,
        |s| {
            if !idle(s) {
                return None;
            }
            if !on_bf(s, "Gravecrawler").is_empty() {
                return ab(s, "Goblin Bombardment", nonmana);
            }
            if pool(s) >= 1 {
                return cast(s, Zone::Graveyard, "Gravecrawler");
            }
            ab(s, "Treasure", is_mana)
        },
        |s, a| {
            names_card(s, a, "Gravecrawler") * 2
                + targets_player(a, P1) * 3
                + chooses_color(a, ManaType::Black)
        },
    )
}

/// Altar of Dementia's "Sacrifice a creature: Target player mills cards equal to the sacrificed
/// creature's power" on Grizzly Bears (CR 701.17a), returned by Luminous Broodmoth's "Whenever a
/// creature you control without flying dies, return it to the battlefield under its owner's control
/// with a flying counter on it" without that counter under Solemnity's "Counters can't be put on
/// artifacts, creatures, enchantments, or lands": two of P1's cards a repetition, at no cost.
pub(crate) fn broodmoth_solemnity_dementia_board(
    db: &CardDatabase,
    armed: Option<&Response>,
) -> Option<Board> {
    let mut sc = scenario(db, 30)?;
    for card in [
        "Luminous Broodmoth",
        "Solemnity",
        "Altar of Dementia",
        "Grizzly Bears",
    ] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    arm(&mut sc, db, armed)?;
    Some(Board {
        runner: finish(sc),
        stop: OFFER_STOP,
        play: |s| {
            (idle(s) && !on_bf(s, "Grizzly Bears").is_empty())
                .then(|| ab(s, "Altar of Dementia", nonmana))
                .flatten()
        },
        score: |s, a| names_card(s, a, "Grizzly Bears") * 2 + targets_player(a, P1) * 3,
    })
}

fn drive_broodmoth_solemnity_dementia(db: &CardDatabase) -> Option<Driven> {
    broodmoth_solemnity_dementia_board(db, None)?.played()
}

/// How many tapped `name` permanents `action` targets.
fn targets_tapped(state: &GameState, action: &GameAction, name: &str) -> i32 {
    let tapped = |target: &TargetRef| {
        matches!(target, TargetRef::Object(id)
            if state.objects.get(id).is_some_and(|o| o.tapped && o.name == name))
    };
    match action {
        GameAction::ChooseTarget {
            target: Some(target),
        } => i32::from(tapped(target)),
        GameAction::SelectTargets { targets } => {
            targets.iter().filter(|target| tapped(target)).count() as i32
        }
        _ => 0,
    }
}

/// Shrieking Drake cast for {U}: Chulane's "Whenever you cast a creature spell, draw a card, then
/// you may put a land card from your hand onto the battlefield" puts the drawn Island onto the
/// battlefield, Earthcraft's "Tap an untapped creature you control: Untap target basic land" taps
/// the Drake (the cost has no {T}, so CR 302.6 does not stop it) to untap the tapped Island, and
/// the Drake's "When this creature enters, return a creature you control to its owner's hand"
/// returns itself: +1 mana, card and land a repetition.
fn drive_drake_earthcraft_chulane(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &[],
        IslandPick::Drawn,
        accepting_chulane,
    )
}

/// The Drake, Earthcraft and Chulane loop's play with Chulane's land drop accepted.
fn accepting_chulane(s: &GameState, a: &GameAction) -> i32 {
    names_card(s, a, "Shrieking Drake") * 2
        + accepts(a)
        + targets_tapped(s, a, "Island") * 3
        + names_card(s, a, "Island")
}

/// [`drive_drake_earthcraft_chulane`] with a Forest held: the accept is owed whatever is drawn,
/// and the land choice puts the drawn Island over the Forest (CR 121.1, CR 733.2a).
fn drive_drake_earthcraft_chulane_over_forest(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &["Forest"],
        IslandPick::Drawn,
        accepting_chulane,
    )
}

/// [`drive_drake_earthcraft_chulane`] with an Island held: the land choice puts the oldest Island
/// in hand and keeps the one just drawn.
fn drive_drake_earthcraft_chulane_held_island(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &["Island"],
        IslandPick::Held,
        accepting_chulane,
    )
}

/// [`drive_drake_earthcraft_chulane`] with two Forests held: Chulane's land choice offers the
/// Forests and the drawn Island, and puts the Island (CR 121.1, CR 733.2a).
fn drive_drake_earthcraft_chulane_over_two_forests(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &["Forest", "Forest"],
        IslandPick::Drawn,
        accepting_chulane,
    )
}

/// [`drive_drake_earthcraft_chulane`] with the land drop answered once by a stored accept, which
/// answers it after that (CR 603.5).
fn drive_drake_earthcraft_chulane_remembered_accept(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &[],
        IslandPick::Drawn,
        |s, a| accepting_chulane(s, a) + remembers(a, AutoMayChoice::Accept) * 2,
    )
}

/// [`drive_drake_earthcraft_chulane_declined`] with the land drop answered once by a stored
/// decline (CR 603.5): offered after the second repetition, two draws gone from 30, so 28
/// (CR 121.4, CR 704.5b).
fn drive_drake_earthcraft_chulane_remembered_decline(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &[],
        IslandPick::Drawn,
        |s, a| declining_chulane(s, a) + remembers(a, AutoMayChoice::Decline),
    )
}

/// Scores a stored answer of `choice`, whose `ExactInstance` scope the tie-break takes.
fn remembers(action: &GameAction, choice: AutoMayChoice) -> i32 {
    i32::from(matches!(
        action,
        GameAction::DecideOptionalEffectAndRemember { choice: given, .. } if *given == choice
    ))
}

/// Shrieking Drake cast for {U}: Torens's "Whenever you cast a creature spell, create a 1/1 green
/// and white Human Soldier creature token with training" resolves above it, and, holding priority
/// over the Drake's enters trigger, Earthcraft taps the Drake to untap the Island before the
/// trigger returns the Drake: +1 token a repetition.
fn drive_drake_earthcraft_torens(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Torens, Fist of the Angels",
        &[],
        IslandPick::Drawn,
        |s, a| {
            names_card(s, a, "Shrieking Drake") * 2
                + targets_tapped(s, a, "Island") * 3
                + names_card(s, a, "Island")
        },
    )
}

/// [`drive_drake_earthcraft_chulane`]'s board with Chulane's land drop declined: P0 draws and
/// puts no land onto the battlefield, the same answer whatever card was drawn (CR 733.2a).
fn drive_drake_earthcraft_chulane_declined(db: &CardDatabase) -> Option<Driven> {
    drive_drake_earthcraft(
        db,
        "Chulane, Teller of Tales",
        &[],
        IslandPick::Drawn,
        declining_chulane,
    )
}

/// The Drake, Earthcraft and Chulane loop's play with Chulane's land drop declined.
fn declining_chulane(s: &GameState, a: &GameAction) -> i32 {
    names_card(s, a, "Shrieking Drake") * 2 - accepts(a) + targets_tapped(s, a, "Island") * 3
}

/// Which Island in P0's hand a land choice puts.
#[derive(Debug, Clone, Copy)]
enum IslandPick {
    /// The newest: the one just drawn.
    Drawn,
    /// The oldest.
    Held,
}

/// Earthcraft, `payoff` and an Island on P0's battlefield and Shrieking Drake and `held` in hand,
/// played round the Drake's cast and return under `score`, a land choice putting `pick`.
fn drive_drake_earthcraft(
    db: &CardDatabase,
    payoff: &str,
    held: &[&str],
    pick: IslandPick,
    score: Score,
) -> Option<Driven> {
    let mut sc = scenario(db, 30)?;
    for card in ["Earthcraft", payoff, "Island"] {
        put(&mut sc, db, P0, card, Zone::Battlefield)?;
    }
    for card in std::iter::once(&"Shrieking Drake").chain(held) {
        put(&mut sc, db, P0, card, Zone::Hand)?;
    }
    let play: Play = match pick {
        IslandPick::Drawn => |s| drake_earthcraft_play(s, IslandPick::Drawn),
        IslandPick::Held => |s| drake_earthcraft_play(s, IslandPick::Held),
    };
    played(finish(sc), OFFER_STOP, play, score)
}

/// [`drive_drake_earthcraft`]'s play.
fn drake_earthcraft_play(s: &GameState, pick: IslandPick) -> Option<GameAction> {
    if let WaitingFor::EffectZoneChoice { cards, .. } = &s.waiting_for {
        let drakes: Vec<ObjectId> = cards
            .iter()
            .copied()
            .filter(|id| s.objects[id].name == "Shrieking Drake")
            .collect();
        if !drakes.is_empty() {
            return Some(GameAction::SelectCards { cards: drakes });
        }
        let mut islands = s.players[0]
            .hand
            .iter()
            .filter(|id| cards.contains(id) && s.objects[*id].name == "Island");
        let island = match pick {
            IslandPick::Drawn => islands.next_back(),
            IslandPick::Held => islands.next(),
        };
        return island.map(|id| GameAction::SelectCards { cards: vec![*id] });
    }
    if !holds_priority(s) {
        return None;
    }
    if !s.stack.is_empty() {
        return (untapped(s, "Shrieking Drake") > 0
            && on_bf(s, "Island").iter().any(|id| s.objects[id].tapped))
        .then(|| ab(s, "Earthcraft", nonmana))
        .flatten();
    }
    in_zone(s, Zone::Hand, "Shrieking Drake")?;
    if pool(s) >= 1 {
        return cast(s, Zone::Hand, "Shrieking Drake");
    }
    tap_for_mana(s, "Island")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::loop_check::ShortcutResponse;
    use crate::analysis::repetition_delta::repetition_state_diff;
    use crate::game::perf_counters::{take_cost_records, TakeCostRecord};
    use crate::game::period_batch::PerformEveryRepetition;
    use crate::game::period_confirm::confirm_for_tests;
    use crate::types::events::{GameEvent, PlayerActionKind};
    use crate::types::game_state::LibrarySearchMemory;

    /// CR 701.23a: the landfall family's falling library is the proposer's, not an opponent's.
    #[test]
    fn the_landfall_family_admits_the_proposers_library_only() {
        let landfall = ResourceFamily::Landfall;
        assert!(family_matches_axis(
            landfall,
            &ResourceAxis::LibraryDelta(P0),
            P0
        ));
        assert!(!family_matches_axis(
            landfall,
            &ResourceAxis::LibraryDelta(P1),
            P0
        ));
    }

    /// CR 724.5 + CR 733.2a: once P1's Opposition Agent ("You control your opponents while
    /// they're searching their libraries.") controls P0's searches, a replay of the Scute Swarm,
    /// Retreat to Coralhelm and Wight of the Reliquary period reads a search P0 does not make
    /// alone, and refuses on the hidden cards it would read.
    #[test]
    fn a_controlled_search_in_a_period_is_refused_on_the_hidden_card() {
        let db = crate::test_support::shared_card_db();
        let board =
            scute_coralhelm_three_lands_board(db).expect("the corpus cards are in the fixture");
        let (reading, mut state) = board.played_to();
        assert!(
            matches!(reading, Ok(Driven::Refused(OfferRefusal::Cover(_)))),
            "reach guard: the period replays to its cover: {reading:?}"
        );
        let covered: Vec<_> = confirm_for_tests(&state)
            .into_iter()
            .filter(|(_, verdict)| matches!(verdict, Err(OfferRefusal::Cover(_))))
            .map(|(span, _)| span)
            .collect();
        assert!(
            !covered.is_empty(),
            "reach guard: a span replays to its cover"
        );
        let face = db
            .get_face_by_name("Opposition Agent")
            .expect("in the fixture");
        let agent = crate::game::deck_loading::create_object_from_card_face(&mut state, face, P1);
        crate::game::zones::remove_from_zone(&mut state, agent, Zone::Library, P1);
        crate::game::zones::add_to_zone(&mut state, agent, Zone::Battlefield, P1);
        state.objects.get_mut(&agent).expect("placed").zone = Zone::Battlefield;
        crate::game::layers::mark_layers_full(&mut state);
        crate::game::public_state::finalize_public_state(&mut state);
        let verdicts = confirm_for_tests(&state);
        for span in &covered {
            assert!(
                verdicts.iter().any(|(named, verdict)| named == span
                    && *verdict
                        == Err(OfferRefusal::UnpredictableOutcome {
                            source: OutcomeSource::HiddenCard,
                        })),
                "{verdicts:?}"
            );
        }
    }

    fn db() -> &'static CardDatabase {
        crate::test_support::shared_card_db()
    }

    /// The board played to its offer of a fixed count, and that count.
    fn offered_at(board: Board) -> (GameState, u32) {
        let (reading, state) = board.played_to();
        match reading {
            Ok(Driven::Offered {
                count: IterationCount::Fixed(n),
                ..
            }) => (state, n),
            other => panic!("reach guard: the board is offered a count: {other:?}"),
        }
    }

    /// `n` declared at `offer`, and every responder's `response` given.
    fn responded(offer: &GameState, n: u32, response: ShortcutResponse) -> GameRunner {
        let mut runner = GameRunner::from_state(offer.clone());
        runner
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(n),
                template: None,
            })
            .expect("the count is declared");
        while matches!(
            runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            runner
                .act(GameAction::RespondToShortcut { response })
                .expect("the answer is given");
        }
        runner
    }

    /// The search dialogue's cards and count.
    fn dialogue(state: &GameState) -> (Vec<ObjectId>, usize) {
        match &state.waiting_for {
            WaitingFor::SearchChoice { cards, count, .. } => (cards.clone(), *count),
            other => panic!("the search dialogue is the prompt: {other:?}"),
        }
    }

    fn select(cards: &[ObjectId]) -> GameAction {
        GameAction::SelectCards {
            cards: cards.to_vec(),
        }
    }

    /// P0's `name` cards in `zone`.
    fn owned(state: &GameState, zone: Zone, name: &str) -> usize {
        (state.objects.values())
            .filter(|object| object.owner == P0 && object.zone == zone && object.name == name)
            .count()
    }

    fn library(state: &GameState) -> Vec<ObjectId> {
        state.library_of(P0).iter().copied().collect()
    }

    fn held_empty(state: &GameState) -> bool {
        (state.library_search_memory.as_deref()).is_none_or(|memory| memory.held.is_empty())
    }

    /// CR 701.24a: P0's library after the take is `at_dialogue`'s, kept to the cards still in it,
    /// shuffled once, with the RNG advanced by that one shuffle.
    fn assert_shuffled_once_from(at_dialogue: &GameState, after: &GameState) {
        let left = library(after);
        let mut expected = at_dialogue.clone();
        expected.library_of_mut(P0).retain(|id| left.contains(id));
        crate::game::library::resolve_and_apply_library_shuffle(&mut expected, P0, &mut Vec::new())
            .expect("P0 is in the game");
        assert_eq!(left, library(&expected), "P0's library order");
        assert_eq!(
            after.rng.get_word_pos(),
            expected.rng.get_word_pos(),
            "the RNG position"
        );
    }

    /// P0's library Forests at `state`, by id.
    fn library_forests(state: &GameState) -> Vec<ObjectId> {
        let mut forests: Vec<ObjectId> = (state.library_of(P0).iter())
            .copied()
            .filter(|id| state.objects[id].name == "Forest")
            .collect();
        forests.sort();
        forests
    }

    /// CR 701.23h + CR 733.2a: an accepted Scute Swarm, Retreat to Coralhelm and Wight of the
    /// Reliquary take asks P0 once for every Forest its repetitions find, and finds exactly those.
    #[test]
    fn an_accepted_search_take_asks_for_its_picks_in_one_dialogue() {
        let (offer, n) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        let mut runner = responded(&offer, n, ShortcutResponse::Accept);
        let forests = library_forests(&offer);
        assert!(
            matches!(
                &runner.state().waiting_for,
                WaitingFor::SearchChoice {
                    player,
                    library_owner: Some(owner),
                    cards,
                    count,
                    up_to: false,
                    allows_partial_find: false,
                    ..
                } if *player == P0 && *owner == P0 && *cards == forests && *count == n as usize
            ),
            "{:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().parked_take.is_some());
        assert_eq!(library_forests(runner.state()), forests, "no Forest moved");
        let (cards, count) = dialogue(runner.state());
        let battlefield_forest = on_bf(runner.state(), "Forest")[0];
        let short = &cards[..count - 1];
        for rejected in [
            short.to_vec(),
            [short, &cards[..1]].concat(),
            [short, &[battlefield_forest]].concat(),
        ] {
            let (waiting, parked) = (
                runner.state().waiting_for.clone(),
                runner.state().parked_take.clone(),
            );
            assert!(runner.act(select(&rejected)).is_err(), "{rejected:?}");
            assert_eq!(runner.state().waiting_for, waiting);
            assert_eq!(runner.state().parked_take, parked);
        }
        runner
            .act(select(&cards))
            .expect("the dialogue is answered");
        let state = runner.state();
        assert_eq!(owned(state, Zone::Library, "Forest"), 0);
        for id in &cards {
            let object = &state.objects[id];
            assert!(
                object.zone == Zone::Battlefield && object.controller == P0 && object.tapped,
                "{id:?}"
            );
        }
        assert!(state.parked_take.is_none());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        assert!(held_empty(state));
    }

    /// CR 701.24a + CR 603.2: each search of a held take publishes its shuffle, and the release
    /// at the take's end shuffles once more without an event.
    #[test]
    fn a_held_take_publishes_one_shuffle_per_search_and_none_at_release() {
        let (offer, _) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        for k in [2, 3] {
            let mut runner = responded(&offer, k, ShortcutResponse::Accept);
            let at_dialogue = runner.state().clone();
            let (cards, count) = dialogue(&at_dialogue);
            let events = runner
                .act(select(&cards[..count]))
                .expect("answered")
                .events;
            let mut recorded: Vec<(u32, usize)> = Vec::new();
            for event in &events {
                match event {
                    GameEvent::ShortcutRepetition { repetition, .. } => {
                        recorded.push((*repetition, 0));
                    }
                    GameEvent::PlayerPerformedAction {
                        player_id,
                        action: PlayerActionKind::ShuffledLibrary,
                        ..
                    } if *player_id == P0 => {
                        recorded.last_mut().expect("after a repetition marker").1 += 1;
                    }
                    _ => {}
                }
            }
            assert_eq!(recorded.last().map(|(at, _)| *at), Some(k), "{recorded:?}");
            assert!(
                recorded.iter().all(|(_, shuffles)| *shuffles == 1),
                "{recorded:?}"
            );
            assert_shuffled_once_from(&at_dialogue, runner.state());
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            );
            assert!(held_empty(runner.state()));
        }
    }

    /// CR 701.24a: the release randomizes every card the take left in P0's library, Islands and
    /// Grizzly Bears included, and keeps P0's search record.
    #[test]
    fn the_release_shuffles_every_card_left_in_the_library() {
        let board = scute_coralhelm_board_over(
            db(),
            &[],
            &[("Forest", 7), ("Island", 7), ("Grizzly Bears", 6)],
            6,
        )
        .expect("fixture cards");
        let (offer, n) = offered_at(board);
        let mut runner = responded(&offer, n, ShortcutResponse::Accept);
        let at_dialogue = runner.state().clone();
        let (cards, count) = dialogue(&at_dialogue);
        assert!(!cards.is_empty(), "reach guard: the dialogue on this board");
        runner.act(select(&cards[..count])).expect("answered");
        let state = runner.state();
        assert!(owned(state, Zone::Library, "Island") > 0);
        assert_shuffled_once_from(&at_dialogue, state);
        assert!(held_empty(state));
        assert!(LibrarySearchMemory::current(state, P0).is_some());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }

    /// CR 701.24a + CR 733.2a: a take that stops where Hedron Crab mills the Grizzly Bears buried
    /// in P1's library into Syr Konrad, the Grim's trigger still releases P0's library.
    #[test]
    fn a_take_stopped_short_releases_the_held_library() {
        let mut board = scute_coralhelm_board_over(
            db(),
            &[("Hedron Crab", P0), ("Syr Konrad, the Grim", P0)],
            &[("Forest", 20)],
            6,
        )
        .expect("fixture cards");
        board.score = |s, a| match a {
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            } => {
                if *player == P1 {
                    1
                } else {
                    -1
                }
            }
            _ => scute_coralhelm_score(s, a),
        };
        let face = db()
            .get_face_by_name("Grizzly Bears")
            .expect("fixture card");
        let bears = crate::game::deck_loading::create_object_from_card_face(
            board.runner.state_mut(),
            face,
            P1,
        );
        let (mut offer, n) = offered_at(board);
        let at = offer
            .library_of(P1)
            .index_of(&bears)
            .expect("in P1's library");
        let p1_library = offer.library_of_mut(P1);
        p1_library.remove(at);
        p1_library.insert(4, bears);
        let mut runner = responded(&offer, n, ShortcutResponse::Accept);
        let at_dialogue = runner.state().clone();
        let (cards, count) = dialogue(&at_dialogue);
        runner.act(select(&cards[..count])).expect("answered");
        let state = runner.state();
        assert!(
            owned(state, Zone::Battlefield, "Forest")
                < owned(&offer, Zone::Battlefield, "Forest") + n as usize
        );
        for id in &cards[..count] {
            assert!(
                state.objects[id].zone == Zone::Battlefield || state.library_of(P0).contains(id),
                "{id:?}"
            );
        }
        assert_shuffled_once_from(&at_dialogue, state);
        assert!(held_empty(state));
        assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0));
    }

    /// CR 733.2b + CR 733.2c: P1, holding Lightning Bolt ("Lightning Bolt deals 3 damage to any
    /// target.") with a Mountain, shortens to the third repetition; the dialogue asks for three
    /// Forests and the take finds the three P0 chose, then gives P1 priority.
    #[test]
    fn a_shortened_search_take_asks_for_the_shortened_count() {
        let mut board = scute_coralhelm_board(db(), &[("Mountain", P1)]).expect("fixture cards");
        {
            let state = board.runner.state_mut();
            let face = db()
                .get_face_by_name("Lightning Bolt")
                .expect("fixture card");
            let bolt = crate::game::deck_loading::create_object_from_card_face(state, face, P1);
            crate::game::zones::remove_from_zone(state, bolt, Zone::Library, P1);
            crate::game::zones::add_to_zone(state, bolt, Zone::Hand, P1);
            state.objects.get_mut(&bolt).expect("created").zone = Zone::Hand;
            crate::game::layers::mark_layers_full(state);
            crate::game::public_state::finalize_public_state(state);
        }
        let (offer, n) = offered_at(board);
        let mut runner = responded(&offer, n, ShortcutResponse::Shorten { at_iteration: 3 });
        let at_dialogue = runner.state().clone();
        let (cards, count) = dialogue(&at_dialogue);
        assert_eq!(count, 3);
        let chosen = &cards[cards.len() - 3..];
        runner.act(select(chosen)).expect("answered");
        let state = runner.state();
        for id in &cards {
            assert_eq!(
                state.objects[id].zone == Zone::Battlefield,
                chosen.contains(id),
                "{id:?}"
            );
        }
        assert_shuffled_once_from(&at_dialogue, state);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1));
    }

    /// The AI holder answers a dialogue whose count exceeds its search beam with the one exact
    /// selection; a dialogue for fewer cards keeps the beam's combinations.
    #[test]
    fn the_ai_answers_an_exact_dialogue_over_its_beam() {
        let (offer, n) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        let selections = |state: &GameState| -> Vec<Vec<ObjectId>> {
            crate::ai_support::legal_actions(state)
                .into_iter()
                .filter_map(|action| match action {
                    GameAction::SelectCards { mut cards } => {
                        cards.sort();
                        Some(cards)
                    }
                    _ => None,
                })
                .collect()
        };
        let full = responded(&offer, n, ShortcutResponse::Accept);
        let (cards, _) = dialogue(full.state());
        assert_eq!(selections(full.state()), vec![cards]);
        let eight = responded(&offer, 8, ShortcutResponse::Accept);
        assert_eq!(dialogue(eight.state()).1, 8);
        assert_eq!(selections(eight.state()).len(), 495);
    }

    /// No viewer's projection carries the parked take, which holds the offer's period.
    #[test]
    fn no_viewer_receives_the_parked_take() {
        let (offer, n) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        let runner = responded(&offer, n, ShortcutResponse::Accept);
        let live = runner.state();
        assert!(live.parked_take.is_some());
        assert!(serde_json::to_string(live)
            .expect("serializes")
            .contains("\"parked_take\""));
        for viewer in [P0, P1] {
            let filtered = crate::game::visibility::filter_state_for_viewer(live, viewer);
            assert!(filtered.parked_take.is_none());
            assert!(!serde_json::to_string(&filtered)
                .expect("serializes")
                .contains("\"parked_take\""));
            assert!(matches!(
                filtered.waiting_for,
                WaitingFor::SearchChoice { .. }
            ));
        }
    }

    /// CR 104.3a + CR 800.4a: the parked take leaves with its holder, and a later search is
    /// answered by its own prompt.
    #[test]
    fn the_parked_take_retires_with_its_prompt() {
        // Three seats: P0 concedes; P1's Evolving Wilds ("{T}, Sacrifice this land: Search your
        // library for a basic land card, put it onto the battlefield tapped, then shuffle.") later
        // searches by its own prompt.
        let mut sc = GameScenario::new_n_player(3, 42);
        sc.at_phase(Phase::PreCombatMain);
        put_n(&mut sc, db(), P0, "Forest", Zone::Library, 20).expect("fixture card");
        for seat in [P1, PlayerId(2)] {
            put_n(&mut sc, db(), seat, "Island", Zone::Library, 30).expect("fixture card");
        }
        for card in [
            "Scute Swarm",
            "Retreat to Coralhelm",
            "Wight of the Reliquary",
            "Grizzly Bears",
        ] {
            put(&mut sc, db(), P0, card, Zone::Battlefield).expect("fixture card");
        }
        let wilds = put(&mut sc, db(), P1, "Evolving Wilds", Zone::Battlefield).expect("fixture");
        put_n(&mut sc, db(), P0, "Forest", Zone::Battlefield, 6).expect("fixture card");
        let mut board = scute_coralhelm_board(db(), &[]).expect("fixture cards");
        board.runner = finish(sc);
        let (offer, n) = offered_at(board);
        let mut runner = responded(&offer, n, ShortcutResponse::Accept);
        assert!(runner.state().parked_take.is_some());
        crate::game::engine::apply(
            runner.state_mut(),
            P0,
            GameAction::Concede { player_id: P0 },
        )
        .expect("a concession is legal");
        assert!(runner.state().parked_take.is_none());
        let activate =
            ab_id(runner.state(), wilds, nonmana).expect("Evolving Wilds has its ability");
        let mut activated = false;
        for _ in 0..40 {
            let state = runner.state();
            match &state.waiting_for {
                WaitingFor::SearchChoice { player, cards, .. } if *player == P1 => {
                    let island = cards[0];
                    runner
                        .act(select(&[island]))
                        .expect("P1 answers its search");
                    let object = &runner.state().objects[&island];
                    assert!(
                        object.zone == Zone::Battlefield && object.tapped,
                        "{object:?}"
                    );
                    return;
                }
                WaitingFor::Priority { player } if *player == P1 && !activated => {
                    activated = true;
                    runner
                        .act(activate.clone())
                        .expect("P1 activates Evolving Wilds");
                }
                _ => {
                    let action = scored(|_| None, |_, _| 0)(state);
                    runner.act(action).expect("the game proceeds");
                }
            }
        }
        panic!(
            "P1's search was never asked: {:?}",
            runner.state().waiting_for
        );
    }

    /// CR 104.1: with two seats, P1's concession ends the game and the parked take with it; no
    /// resolution is live at the dialogue.
    #[test]
    fn the_parked_take_ends_with_the_game() {
        let (offer, n) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        let mut runner = responded(&offer, n, ShortcutResponse::Accept);
        let state = runner.state();
        assert!(state.parked_take.is_some());
        assert!(state.resolving_stack_entry.is_none() && state.resolution_stack.is_empty());
        crate::game::engine::apply(
            runner.state_mut(),
            P1,
            GameAction::Concede { player_id: P1 },
        )
        .expect("a concession is legal");
        assert!(runner.state().game_end.is_some());
        assert!(runner.state().parked_take.is_none());
    }

    /// A parked take answers only its own dialogue: P0's real Wight of the Reliquary search,
    /// made from priority after a take, is resolved by its own prompt.
    #[test]
    fn the_parked_take_is_keyed_on_its_own_prompt() {
        let (offer, n) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        let parked = responded(&offer, n, ShortcutResponse::Accept)
            .state()
            .parked_take
            .clone();
        assert!(parked.is_some());
        let mut runner = responded(&offer, 1, ShortcutResponse::Accept);
        let (cards, count) = dialogue(runner.state());
        runner
            .act(select(&cards[..count]))
            .expect("the take of one");
        let answer = scored(|_| None, scute_coralhelm_score);
        let mut activated = false;
        for _ in 0..40 {
            let state = runner.state();
            let action = match &state.waiting_for {
                WaitingFor::SearchChoice { .. } if activated => break,
                _ if crate::ai_support::legal_actions(state)
                    .contains(&GameAction::DeclineShortcut) =>
                {
                    GameAction::DeclineShortcut
                }
                _ if idle(state) && !activated => {
                    activated = true;
                    ab(state, "Wight of the Reliquary", nonmana).expect("the Wight's ability")
                }
                _ => answer(state),
            };
            runner.act(action).expect("the game proceeds");
        }
        let (cards, _) = dialogue(runner.state());
        let forest = cards
            .iter()
            .copied()
            .find(|id| runner.state().objects[id].name == "Forest")
            .expect("a Forest is offered");
        runner.state_mut().parked_take = parked.clone();
        runner
            .act(select(&[forest]))
            .expect("the Wight's search is answered");
        assert_eq!(runner.state().objects[&forest].zone, Zone::Battlefield);
        assert_eq!(runner.state().parked_take, parked);
    }

    /// The parked take and the search record are not restored together: a restore before the
    /// dialogue or during it withdraws the take and leaves P0's board unchanged.
    #[test]
    fn a_restored_take_is_withdrawn() {
        let (offer, n) = offered_at(scute_coralhelm_board(db(), &[]).expect("fixture cards"));
        let roundtrip = |state: &GameState| -> GameRunner {
            let json = serde_json::to_string(state).expect("serializes");
            GameRunner::from_state(serde_json::from_str(&json).expect("deserializes"))
        };
        let unchanged = |before: &GameState, after: &GameState| {
            assert!(matches!(after.waiting_for, WaitingFor::Priority { player } if player == P0));
            assert_eq!(library(after), library(before));
            assert_eq!(on_bf(after, "Forest"), on_bf(before, "Forest"));
            assert!(after.parked_take.is_none());
        };
        let mut declared = GameRunner::from_state(offer.clone());
        declared
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(n),
                template: None,
            })
            .expect("declared");
        let mut restored = roundtrip(declared.state());
        restored
            .act(GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            })
            .expect("accepted");
        unchanged(declared.state(), restored.state());

        let at_dialogue = responded(&offer, n, ShortcutResponse::Accept);
        let mut restored = roundtrip(at_dialogue.state());
        let parked = restored.state().parked_take.clone().expect("serialized");
        assert_eq!(restored.state().waiting_for, parked.prompt);
        let (cards, count) = dialogue(restored.state());
        restored.act(select(&cards[..count])).expect("answered");
        unchanged(at_dialogue.state(), restored.state());
    }

    /// CR 733.2a + CR 117.3d: on P1's turn, a take P0 proposed that is withdrawn — a seat leaves
    /// during the dialogue, or a restore drops P0's search record — hands priority back to P0.
    #[test]
    fn a_take_withdrawn_on_another_players_turn_hands_priority_to_its_proposer() {
        let mut sc = GameScenario::new_n_player(3, 42);
        sc.at_phase(Phase::PreCombatMain);
        put_n(&mut sc, db(), P0, "Forest", Zone::Library, 20).expect("fixture card");
        for seat in [P1, PlayerId(2)] {
            put_n(&mut sc, db(), seat, "Island", Zone::Library, 30).expect("fixture card");
        }
        for card in [
            "Scute Swarm",
            "Retreat to Coralhelm",
            "Wight of the Reliquary",
            "Grizzly Bears",
        ] {
            put(&mut sc, db(), P0, card, Zone::Battlefield).expect("fixture card");
        }
        put_n(&mut sc, db(), P0, "Forest", Zone::Battlefield, 6).expect("fixture card");
        let mut board = scute_coralhelm_board(db(), &[]).expect("fixture cards");
        board.runner = finish(sc);
        let state = board.runner.state_mut();
        state.active_player = P1;
        state.priority_player = P0;
        state.set_waiting_for(WaitingFor::Priority { player: P0 });
        let (offer, n) = offered_at(board);
        assert_eq!(offer.active_player, P1);
        let handed_back = |state: &GameState| {
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
            assert!(state.parked_take.is_none());
        };
        let roundtrip = |state: &GameState| -> GameRunner {
            let json = serde_json::to_string(state).expect("serializes");
            GameRunner::from_state(serde_json::from_str(&json).expect("deserializes"))
        };

        let mut conceded = responded(&offer, n, ShortcutResponse::Accept);
        assert!(conceded.state().parked_take.is_some());
        crate::game::engine::apply(
            conceded.state_mut(),
            PlayerId(2),
            GameAction::Concede {
                player_id: PlayerId(2),
            },
        )
        .expect("a concession is legal");
        let (cards, count) = dialogue(conceded.state());
        conceded.act(select(&cards[..count])).expect("answered");
        handed_back(conceded.state());

        let mut restored = roundtrip(responded(&offer, n, ShortcutResponse::Accept).state());
        let (cards, count) = dialogue(restored.state());
        restored.act(select(&cards[..count])).expect("answered");
        handed_back(restored.state());

        let mut declared = GameRunner::from_state(offer.clone());
        declared
            .act(GameAction::DeclareShortcut {
                count: IterationCount::Fixed(n),
                template: None,
            })
            .expect("declared");
        let mut restored = roundtrip(declared.state());
        assert!(matches!(
            restored.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ));
        while matches!(
            restored.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ) {
            restored
                .act(GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                })
                .expect("accepted");
        }
        handed_back(restored.state());
    }

    /// `n` repetitions taken from `offer` and accepted, applied in closed form where that holds and
    /// each performed when `every`.
    fn taken(offer: &GameState, n: u32, every: bool) -> (GameState, TakeCostRecord) {
        let _every = every.then(PerformEveryRepetition::enter);
        let take = responded(offer, n, ShortcutResponse::Accept);
        let record = take_cost_records().pop().expect("the take is recorded");
        assert_eq!((record.count, record.delivered), (n, n), "every: {every}");
        (take.state().clone(), record)
    }

    /// CR 733.2a + CR 733.2c: a take of `n` performs at most four repetitions, applies the rest,
    /// and ends where performing each of them does; the state it ends in.
    fn applied_as_performed(offer: &GameState, n: u32) -> GameState {
        let (state, record) = taken(offer, n, false);
        let performed = record.cycles.len();
        assert!(
            performed <= 4 && record.applied as usize == n as usize - performed,
            "performed {performed}, applied {}",
            record.applied
        );
        let (every, record) = taken(offer, n, true);
        assert_eq!(record.applied, 0, "each repetition is performed");
        assert_eq!(repetition_state_diff(&state, &every), vec![]);
        state
    }

    /// The offer frame of the row named `name`.
    fn row_offer(name: &str) -> GameState {
        let row = (CORPUS.iter().find(|row| row.name == name)).expect("the row is in the corpus");
        let RowSpec::Driven { driver, .. } = &row.spec else {
            panic!("{name} is driven");
        };
        offer_frame(db(), MAIN, *driver).expect("the row is offered")
    }

    fn mana(state: &GameState, color: ManaType) -> usize {
        state.players[0].mana_pool.count_color(color)
    }

    /// A take of 24 from the row's offer, [`applied_as_performed`]; `gain` is the mana the cards
    /// make each repetition beyond what they spend.
    fn a_row_applies(name: &str, gain: Option<(ManaType, usize)>) {
        let offer = row_offer(name);
        let state = applied_as_performed(&offer, 24);
        if let Some((color, each)) = gain {
            assert_eq!(mana(&state, color), mana(&offer, color) + 24 * each);
        }
    }

    #[test]
    fn appa_airbending_aang_applies() {
        a_row_applies(
            "Doc Aurlock, Grizzled Genius + Aang, Swift Savior + Appa, Steadfast Guardian",
            None,
        );
    }

    /// Seven Islands untapped for seven {U} against Deadeye Navigator's {1}{U}.
    #[test]
    fn palinchron_blinked_by_deadeye_navigator_applies() {
        a_row_applies("Palinchron + Deadeye Navigator", Some((ManaType::Blue, 5)));
    }

    /// Nine {G} for a power of nine against {G}, {3} and {1}.
    #[test]
    fn selvala_untapped_by_staff_of_domination_applies() {
        a_row_applies(
            "Selvala, Heart of the Wilds + Staff of Domination",
            Some((ManaType::Green, 4)),
        );
    }

    #[test]
    fn saheeli_copying_felidar_guardian_applies() {
        a_row_applies("Felidar Guardian + Saheeli Rai", None);
    }

    /// Two Swamps return untapped each time.
    #[test]
    fn worldgorger_dragon_under_animate_dead_applies() {
        a_row_applies(
            "Worldgorger Dragon + Animate Dead",
            Some((ManaType::Black, 2)),
        );
    }

    /// Two {C} against Sol Ring's {1}.
    #[test]
    fn sol_ring_returned_by_tidespout_tyrant_applies() {
        a_row_applies(
            "Tidespout Tyrant + Sol Ring + Ornithopter",
            Some((ManaType::Colorless, 1)),
        );
    }

    #[test]
    fn abdel_adrian_exiling_restoration_angel_applies() {
        a_row_applies("Abdel Adrian + Restoration Angel + Ephemerate", None);
    }

    /// Five {R} against Seething Song's {2}{R}.
    #[test]
    fn blazing_firesinger_blinked_by_displacer_kitten_applies() {
        a_row_applies(
            "Displacer Kitten + Blazing Firesinger",
            Some((ManaType::Red, 2)),
        );
    }

    #[test]
    fn spawn_sacrificed_to_spawning_pit_applies() {
        a_row_applies("Pitiless Plunderer + Spawning Pit + Doubling Season", None);
    }

    #[test]
    fn karmic_guide_exiled_by_abdel_adrian_applies() {
        a_row_applies(
            "Carrion Feeder + Karmic Guide + Abdel Adrian, Gorion's Ward",
            None,
        );
    }

    #[test]
    fn shrieking_drake_beside_new_soldiers_applies() {
        a_row_applies(
            "Shrieking Drake + Earthcraft + Torens, Fist of the Angels",
            None,
        );
    }

    /// CR 601.2h: a Treasure sacrificed for its mana is found by its place among the payer's
    /// sources, so a take spends the ones P0 had before it.
    #[test]
    fn a_treasure_from_before_the_take_is_spent_by_its_place() {
        let offer = row_offer("Dockside Extortionist + Temur Sabertooth");
        let state = applied_as_performed(&offer, 24);
        let before = on_bf(&offer, "Treasure");
        let left = on_bf(&state, "Treasure");
        assert!(
            before.iter().any(|treasure| !left.contains(treasure)),
            "{before:?} {left:?}"
        );
    }

    /// The Sol Ring P0 taps and Tidespout Tyrant returns: the older of the two.
    fn looped_ring(state: &GameState) -> Option<ObjectId> {
        (state.objects.values())
            .filter(|object| object.name == "Sol Ring")
            .map(|object| object.id)
            .min()
    }

    /// CR 601.2h: a Sol Ring Tidespout Tyrant returns was tapped, not sacrificed, for its mana, so
    /// each repetition names that same Ring beside an untapped one.
    #[test]
    fn a_returned_source_is_the_same_card_each_time() {
        let mut sc = scenario(db(), 30).expect("the board");
        for card in ["Tidespout Tyrant", "Sol Ring", "Sol Ring"] {
            put(&mut sc, db(), P0, card, Zone::Battlefield).expect("in the fixture");
        }
        put(&mut sc, db(), P0, "Ornithopter", Zone::Hand).expect("in the fixture");
        let (offer, _) = offered_at(Board {
            runner: finish(sc),
            stop: OFFER_STOP,
            play: |s| {
                if !idle(s) {
                    return None;
                }
                let ring = looped_ring(s)?;
                let object = &s.objects[&ring];
                (object.zone == Zone::Battlefield && !object.tapped)
                    .then(|| ab_id(s, ring, is_mana))
                    .flatten()
                    .or_else(|| cast(s, Zone::Hand, "Ornithopter"))
                    .or_else(|| {
                        (object.zone == Zone::Hand && pool(s) >= 1).then(|| cast_id(s, ring))
                    })
            },
            score: |s, a| {
                names_id(a, looped_ring(s)) * 2 + names_card(s, a, "Ornithopter")
                    - names_card(s, a, "Tidespout Tyrant") * 5
            },
        });
        let state = applied_as_performed(&offer, 24);
        let rings = |state: &GameState| {
            (state.objects.values())
                .filter(|object| object.name == "Sol Ring")
                .map(|object| (object.id, object.incarnation))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let (before, after) = (rings(&offer), rings(&state));
        assert_eq!(after.len(), 2, "both Rings are still there");
        let ring = looped_ring(&offer).expect("the looped Ring");
        for (id, incarnation) in before {
            assert_eq!(after[&id] == incarnation, id != ring, "{id:?}");
        }
        assert_eq!(pool(&state), pool(&offer) + 24);
    }

    /// CR 608.2h: Selvala's greatest power is read again each repetition: beside Impervious
    /// Greatwurm (16/16) Wake Thrasher ("Whenever a permanent you control becomes untapped, this
    /// creature gets +1/+1 until end of turn.") grows by two until its own power is the greatest,
    /// and the loop is offered to there.
    #[test]
    fn a_growing_power_ends_the_offer_where_it_becomes_the_greatest() {
        let board = |creatures: &[&str]| {
            selvala_staff_board(db(), creatures).expect("the cards are in the fixture")
        };
        assert_eq!(offered_at(board(&["Ancient Brontodon"])).1, 1000);
        let (offer, count) = offered_at(board(&["Impervious Greatwurm", "Wake Thrasher"]));
        let thrasher = on_bf(&offer, "Wake Thrasher")[0];
        let power = offer.objects[&thrasher]
            .power(Reader::Outside)
            .expect("a creature");
        assert_eq!(
            untapped(&offer, "Selvala, Heart of the Wilds"),
            0,
            "reach: a repetition untaps Selvala before she makes mana"
        );
        assert_eq!(count as i32, (17 - power) / 2, "from a power of {power}");
        let (state, record) = taken(&offer, count, false);
        assert!(record.applied > 0, "{record:?}");
        assert_eq!(
            state.objects[&thrasher].power(Reader::Outside),
            Some(power + 2 * count as i32)
        );
        let (every, _) = taken(&offer, count, true);
        assert_eq!(repetition_state_diff(&state, &every), vec![]);
    }

    /// A loop that untaps its own mana sources, and the two ways its player can tap them.
    struct ManaLoop {
        board: fn(&CardDatabase) -> Option<GameRunner>,
        /// Taps one of the untapped sources.
        tap: Play,
        /// The next play of the repetition itself, made while the stack is empty.
        next: Play,
        /// Whether an idle board with every source tapped stands at the start of a repetition.
        begins: fn(&GameState) -> bool,
        /// What the player taps by hand in the loop whose payments tap for themselves.
        by_hand: Play,
        score: Score,
        /// The mana a repetition makes beyond what it spends, by the cards.
        gain: &'static [(ManaType, usize)],
    }

    const NOTHING: Play = |_| None;

    /// P0's mana of each type, in the order of `ManaType::ALL`.
    fn colors(state: &GameState) -> [usize; 6] {
        ManaType::ALL.map(|color| mana(state, color))
    }

    /// Whether P0 taps a source whenever it is untapped, or leaves it to the payments.
    #[derive(Clone, Copy, Debug)]
    enum Taps {
        First,
        ByPayment,
    }

    impl ManaLoop {
        fn play(&self, taps: Taps, state: &GameState) -> Option<GameAction> {
            let tapped = match taps {
                Taps::First => holds_priority(state).then(|| (self.tap)(state)).flatten(),
                Taps::ByPayment => (self.by_hand)(state),
            };
            tapped.or_else(|| idle(state).then(|| (self.next)(state)).flatten())
        }

        fn answer(&self, taps: Taps, state: &GameState) -> GameAction {
            self.play(taps, state)
                .unwrap_or_else(|| scored(|_| None, self.score)(state))
        }

        /// The state the loop is offered in, for exactly the mana [`Self::gain`] names.
        fn offered(&self, taps: Taps) -> GameState {
            let mut runner = (self.board)(db()).expect("the cards are in the fixture");
            let reading = answer_to_offer(&mut runner, 80, |state| self.answer(taps, state));
            let Ok(Driven::Offered {
                certificate,
                count: IterationCount::Fixed(1000),
            }) = &reading
            else {
                panic!("reach guard: offered, tapped {taps:?}: {reading:?}");
            };
            for color in ManaType::ALL {
                let named = certificate
                    .unbounded
                    .contains(&ResourceAxis::Mana(P0, color));
                let gained = self.gain.iter().any(|(gained, _)| *gained == color);
                assert_eq!(named, gained, "{color:?} is offered, tapped {taps:?}");
            }
            runner.state().clone()
        }

        /// What `state` holds once it is played on by hand, any offer declined, to where `n` whole
        /// repetitions have passed and the next begins.
        fn made(&self, taps: Taps, state: &GameState, n: usize) -> [usize; 6] {
            let mut runner = GameRunner::from_state(state.clone());
            if matches!(offered_or_over(state), Some(Driven::Offered { .. })) {
                runner.act(GameAction::DeclineShortcut).expect("declined");
            }
            runner.state_mut().loop_detection = LoopDetectionMode::Off;
            let mut begun = 0;
            loop {
                let state = runner.state();
                let begins = idle(state) && (self.tap)(state).is_none() && (self.begins)(state);
                if begins && begun == n {
                    return colors(state);
                }
                begun += usize::from(begins);
                let action = self.answer(taps, state);
                runner.act(action).expect("played");
            }
        }

        /// CR 733.2a + CR 733.2c: `offer`, taken `n` times, leaves `n` times what a repetition
        /// makes beside the mana it was offered with. Returns the states left.
        fn adds_up(&self, offer: &GameState) -> [(usize, GameState); 4] {
            [1, 2, 3, 30].map(|n| {
                let mut due = colors(offer);
                for (color, each) in self.gain {
                    due[ManaType::ALL
                        .iter()
                        .position(|of| of == color)
                        .expect("a type")] += n * each;
                }
                let take = responded(offer, n as u32, ShortcutResponse::Accept);
                assert_eq!(colors(take.state()), due, "{:?} taken {n}", ManaType::ALL);
                (n, take.state().clone())
            })
        }

        /// The loop adds up whether P0 taps each source whenever it is untapped or leaves that to
        /// the payments, and a take leaves what the same count played by hand leaves.
        fn leaves_what_it_makes_by_hand(&self) {
            for taps in [Taps::First, Taps::ByPayment] {
                let offer = self.offered(taps);
                for (n, take) in self.adds_up(&offer) {
                    let by_hand = self.made(Taps::First, &offer, n);
                    let played_on = self.made(Taps::First, &take, 0);
                    assert_eq!(played_on, by_hand, "{n} by hand, {taps:?}");
                }
            }
        }

        /// The loop adds up when its payments are made as its player showed them.
        fn leaves_what_its_shown_payments_make(&self) {
            self.adds_up(&self.offered(Taps::ByPayment));
        }
    }

    /// The untap for {3} and its copy for {2} against two taps for {C}{C}{C}.
    #[test]
    fn basalt_monolith_with_rings_of_brighthearth_leaves_what_it_makes_by_hand() {
        ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                put(&mut sc, db, P0, "Basalt Monolith", Zone::Battlefield)?;
                put(&mut sc, db, P0, "Rings of Brighthearth", Zone::Battlefield)?;
                put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 2)?;
                Some(finish(sc))
            },
            tap: |s| tap_for_mana(s, "Basalt Monolith"),
            next: |s| ab(s, "Basalt Monolith", nonmana),
            begins: |_| true,
            by_hand: |s| {
                (holds_priority(s) && s.stack.len() == 1)
                    .then(|| tap_for_mana(s, "Basalt Monolith"))
                    .flatten()
            },
            score: |s, a| accepts(a) + names_card(s, a, "Basalt Monolith"),
            gain: &[(ManaType::Colorless, 1)],
        }
        .leaves_what_it_makes_by_hand();
    }

    /// The untap for {4} less {2} against a tap for {C}{C}{C}.
    #[test]
    fn grim_monolith_with_power_artifact_leaves_what_it_makes_by_hand() {
        ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                let grim = put(&mut sc, db, P0, "Grim Monolith", Zone::Battlefield)?;
                let mut runner = finish(sc);
                install(&mut runner, db, "Power Artifact", Some(grim))?;
                Some(runner)
            },
            tap: |s| tap_for_mana(s, "Grim Monolith"),
            next: |s| ab(s, "Grim Monolith", nonmana),
            begins: |_| true,
            by_hand: |_| None,
            score: |s, a| names_card(s, a, "Grim Monolith"),
            gain: &[(ManaType::Colorless, 1)],
        }
        .leaves_what_it_makes_by_hand();
    }

    /// `cards` and Isochron Scepter on the battlefield, Dramatic Reversal under it ("Untap all
    /// nonland permanents you control.", cast as a copy for {2}), and the two lands that paid for
    /// the Scepter tapped.
    fn scepter(db: &CardDatabase, cards: &[&str]) -> Option<GameRunner> {
        let mut sc = scenario(db, 30)?;
        put(&mut sc, db, P0, "Isochron Scepter", Zone::Hand)?;
        put(&mut sc, db, P0, "Dramatic Reversal", Zone::Hand)?;
        put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 2)?;
        for card in cards {
            put(&mut sc, db, P0, card, Zone::Battlefield)?;
        }
        let mut runner = finish(sc);
        while let Some(land) = tap_for_mana(runner.state(), "Wastes") {
            runner.act(land).ok()?;
        }
        let cast = cast(runner.state(), Zone::Hand, "Isochron Scepter")?;
        runner.act(cast).ok()?;
        while !(idle(runner.state()) && on_bf(runner.state(), "Isochron Scepter").len() == 1) {
            let action = scored(NOTHING, reversal)(runner.state());
            runner.act(action).ok()?;
        }
        Some(runner)
    }

    fn reversal(state: &GameState, action: &GameAction) -> i32 {
        accepts(action) + names_card(state, action, "Dramatic Reversal")
    }

    fn use_scepter(state: &GameState) -> Option<GameAction> {
        (untapped(state, "Isochron Scepter") > 0)
            .then(|| ab(state, "Isochron Scepter", nonmana))
            .flatten()
    }

    /// P0 taps one of `cards` with the Scepter's ability on the stack.
    fn in_response(state: &GameState, cards: &[&str]) -> Option<GameAction> {
        (holds_priority(state) && !state.stack.is_empty() && use_scepter(state).is_none())
            .then(|| cards.iter().find_map(|card| tap_for_mana(state, card)))
            .flatten()
    }

    /// The Scepter's loop over `board`, paid by tapping, every mana of a chosen color {U}.
    fn scepter_loop(
        board: fn(&CardDatabase) -> Option<GameRunner>,
        by_hand: Play,
        gain: &'static [(ManaType, usize)],
    ) -> ManaLoop {
        ManaLoop {
            board,
            tap: NOTHING,
            next: use_scepter,
            begins: |_| true,
            by_hand,
            score: |s, a| reversal(s, a) + chooses_color(a, ManaType::Blue),
            gain,
        }
    }

    /// Isochron Scepter's {2} for Dramatic Reversal against a tap for {C}{C}{C}.
    #[test]
    fn basalt_monolith_with_isochron_scepter_leaves_what_it_makes_by_hand() {
        ManaLoop {
            board: |db| scepter(db, &["Basalt Monolith"]),
            tap: |s| tap_for_mana(s, "Basalt Monolith"),
            next: use_scepter,
            begins: |_| true,
            by_hand: |_| None,
            score: reversal,
            gain: &[(ManaType::Colorless, 1)],
        }
        .leaves_what_it_makes_by_hand();
    }

    /// Marwyn's tap for {G} equal to her power of 7 against the untap for {3}: of the Sword's "As
    /// long as equipped creature is tapped, tapped creatures you control get +2/+0." the engine asks
    /// whether the Sword is tapped.
    #[test]
    fn marwyn_with_sword_of_the_paruns_leaves_what_it_makes_by_hand() {
        ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                let marwyn = put(&mut sc, db, P0, "Marwyn, the Nurturer", Zone::Battlefield)?;
                let mut runner = finish(sc);
                set_plus_counters(&mut runner, marwyn, 6)?;
                install(&mut runner, db, "Sword of the Paruns", Some(marwyn))?;
                Some(runner)
            },
            tap: |s| tap_for_mana(s, "Marwyn, the Nurturer"),
            next: |s| ab(s, "Sword of the Paruns", has("{3}")),
            begins: |_| true,
            by_hand: |_| None,
            score: |s, a| {
                names_card(s, a, "Marwyn, the Nurturer")
                    + accepts(a)
                    + match a {
                        GameAction::ChooseBranch { index } => *index as i32,
                        _ => 0,
                    }
            },
            gain: &[(ManaType::Green, 4)],
        }
        .leaves_what_it_makes_by_hand();
    }

    /// CR 400.7: Tidespout Tyrant returns each Monolith as the other is cast, for {3} and {2}
    /// against two taps for {C}{C}{C}, so each is a new object every time.
    #[test]
    fn two_monoliths_returned_by_tidespout_tyrant_leave_what_they_make_by_hand() {
        ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                put(&mut sc, db, P0, "Tidespout Tyrant", Zone::Battlefield)?;
                put(&mut sc, db, P0, "Grim Monolith", Zone::Battlefield)?;
                put(&mut sc, db, P0, "Basalt Monolith", Zone::Hand)?;
                Some(finish(sc))
            },
            tap: |s| {
                (idle(s))
                    .then(|| {
                        tap_for_mana(s, "Grim Monolith")
                            .or_else(|| tap_for_mana(s, "Basalt Monolith"))
                    })
                    .flatten()
            },
            next: |s| {
                cast(s, Zone::Hand, "Basalt Monolith")
                    .or_else(|| cast(s, Zone::Hand, "Grim Monolith"))
            },
            begins: |s| in_zone(s, Zone::Hand, "Basalt Monolith").is_some(),
            by_hand: |_| None,
            score: |s, a| {
                names_card(s, a, "Basalt Monolith") + names_card(s, a, "Grim Monolith")
                    - names_card(s, a, "Tidespout Tyrant") * 5
            },
            gain: &[(ManaType::Colorless, 1)],
        }
        .leaves_what_it_makes_by_hand();
    }

    fn printed_monolith(state: &GameState) -> Option<ObjectId> {
        (on_bf(state, "Basalt Monolith").into_iter()).find(|id| !state.objects[id].is_token)
    }

    /// CR 400.7: Tidespout Tyrant returns Basalt Monolith as Ornithopter is cast and Ornithopter as
    /// the Monolith is; Mirrorworks ("Whenever another nontoken artifact you control enters, you
    /// may pay {2}. If you do, create a token that's a copy of that artifact.") copies the
    /// Monolith: {3} and {2} against a tap of the Monolith and one of a token never tapped before.
    #[test]
    fn basalt_monolith_copied_by_mirrorworks_leaves_what_it_makes_by_hand() {
        ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                for card in ["Tidespout Tyrant", "Mirrorworks", "Basalt Monolith"] {
                    put(&mut sc, db, P0, card, Zone::Battlefield)?;
                }
                put(&mut sc, db, P0, "Ornithopter", Zone::Hand)?;
                Some(finish(sc))
            },
            tap: |s| tap_for_mana(s, "Basalt Monolith"),
            next: |s| {
                cast(s, Zone::Hand, "Basalt Monolith")
                    .or_else(|| cast(s, Zone::Hand, "Ornithopter"))
            },
            begins: |s| printed_monolith(s).is_some(),
            by_hand: |s| {
                (idle(s) && on_bf(s, "Basalt Monolith").len() == 1)
                    .then(|| tap_for_mana(s, "Basalt Monolith"))
                    .flatten()
            },
            score: |s, a| {
                let monolith = printed_monolith(s);
                let copies = if monolith.is_some() { 1 } else { -1 };
                accepts(a) * copies + names_id(a, monolith) + names_card(s, a, "Ornithopter")
                    - names_card(s, a, "Tidespout Tyrant") * 5
                    - names_card(s, a, "Mirrorworks") * 5
            },
            gain: &[(ManaType::Colorless, 1)],
        }
        .leaves_what_it_makes_by_hand();
    }

    const ANY_COLOR: [&str; 3] = ["Chromatic Lantern", "Coalition Relic", "Mox Opal"];

    /// Mox Jet and Mox Ruby pay, and Chromatic Lantern is tapped in response for {U}.
    #[test]
    fn a_loop_whose_payments_keep_one_color_apart_is_offered_it() {
        scepter_loop(
            |db| scepter(db, &["Mox Jet", "Mox Ruby", "Chromatic Lantern"]),
            |s| in_response(s, &["Chromatic Lantern"]),
            &[(ManaType::Blue, 1)],
        )
        .leaves_what_its_shown_payments_make();
    }

    /// Sol Ring's {C}{C} pays and the {U} of Chromatic Lantern stays; `save` rewrites the offer
    /// as a saved game holds it.
    fn ring_and_lantern(save: impl Fn(&mut serde_json::Value)) {
        let ring = scepter_loop(
            |db| scepter(db, &["Sol Ring", "Chromatic Lantern"]),
            |s| in_response(s, &["Chromatic Lantern"]),
            &[(ManaType::Blue, 1)],
        );
        let offer = ring.offered(Taps::ByPayment);
        let mut saved = serde_json::to_value(&offer).expect("saved");
        save(&mut saved);
        ring.adds_up(&serde_json::from_value(saved).expect("loaded"));
    }

    #[test]
    fn a_ring_pays_and_the_lantern_beside_it_keeps_its_color() {
        ring_and_lantern(|_| {});
    }

    /// How many `payments` fields `saved` held, each taken out.
    fn without_payments(saved: &mut serde_json::Value) -> usize {
        match saved {
            serde_json::Value::Object(fields) => {
                usize::from(fields.remove("payments").is_some())
                    + fields.values_mut().map(without_payments).sum::<usize>()
            }
            serde_json::Value::Array(items) => items.iter_mut().map(without_payments).sum(),
            _ => 0,
        }
    }

    #[test]
    fn an_offer_saved_without_its_payments_is_taken() {
        ring_and_lantern(|saved| {
            assert!(
                without_payments(saved) > 0,
                "reach guard: the offer held them"
            );
        });
    }

    /// Of {C}{C}, {U}, {U} and {U}, the Ring pays {2} and the rest is tapped in response.
    #[test]
    fn four_rocks_leave_every_color_their_payment_did_not_need() {
        scepter_loop(
            |db| {
                scepter(
                    db,
                    &[
                        "Sol Ring",
                        "Chromatic Lantern",
                        "Coalition Relic",
                        "Mox Opal",
                    ],
                )
            },
            |s| in_response(s, &ANY_COLOR),
            &[(ManaType::Blue, 3)],
        )
        .leaves_what_its_shown_payments_make();
    }

    /// CR 601.2g: the Lantern and the Relic tapped for {R}{R} as the cost is paid by hand, and what
    /// else `board` holds tapped in response.
    fn red_by_hand(
        board: fn(&CardDatabase) -> Option<GameRunner>,
        gain: &'static [(ManaType, usize)],
    ) -> ManaLoop {
        let by_hand = |s: &GameState| {
            if !matches!(s.waiting_for, WaitingFor::ManaPayment { .. }) {
                return in_response(s, &["Sol Ring", "Mox Opal"]);
            }
            (mana(s, ManaType::Red) < 2)
                .then(|| {
                    ["Chromatic Lantern", "Coalition Relic"]
                        .iter()
                        .find_map(|rock| tap_for_mana(s, rock))
                })
                .flatten()
                .or(Some(GameAction::PassPriority))
        };
        let mut red = scepter_loop(board, by_hand, gain);
        red.next = |s| {
            let GameAction::ActivateAbility {
                source_id,
                ability_index,
                ..
            } = use_scepter(s)?
            else {
                return None;
            };
            Some(GameAction::ActivateAbility {
                source_id,
                ability_index,
                payment_mode: CastPaymentMode::Manual,
            })
        };
        red.score = |s, a| {
            let paid = !s.stack.is_empty() && untapped(s, "Isochron Scepter") == 0;
            let color = if paid { ManaType::Blue } else { ManaType::Red };
            reversal(s, a) + chooses_color(a, color)
        };
        red
    }

    #[test]
    fn a_payment_made_by_hand_is_repeated_as_it_was_made() {
        red_by_hand(
            |db| scepter(db, &["Sol Ring", "Chromatic Lantern", "Coalition Relic"]),
            &[(ManaType::Colorless, 2)],
        )
        .leaves_what_its_shown_payments_make();
    }

    #[test]
    fn a_rock_that_did_not_pay_keeps_its_color_from_the_take() {
        red_by_hand(|db| scepter(db, &ANY_COLOR), &[(ManaType::Blue, 1)])
            .leaves_what_its_shown_payments_make();
    }

    /// CR 605.3a: Dimir Signet ("{1}, {T}: Add {U}{B}.") has its {1} paid by Sol Ring, whose other
    /// {C} and the {U} pay {2}.
    #[test]
    fn a_mana_abilitys_own_cost_is_paid_as_it_was_shown() {
        scepter_loop(
            |db| scepter(db, &["Sol Ring", "Dimir Signet"]),
            |s| idle(s).then(|| tap_for_mana(s, "Dimir Signet")).flatten(),
            &[(ManaType::Black, 1)],
        )
        .leaves_what_its_shown_payments_make();
    }

    /// CR 702.51a + CR 702.27a: Birgi and four Bears convoke Sprout Swarm ("Create a 1/1 green
    /// Saproling creature token.") with its buyback, {1}{G} and {3}. Intruder Alarm untaps them,
    /// and Birgi adds {R}, which a payment from the pool would spend.
    #[test]
    fn a_convoked_spell_leaves_the_mana_it_was_shown_leaving() {
        ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                put(&mut sc, db, P0, "Intruder Alarm", Zone::Battlefield)?;
                put(
                    &mut sc,
                    db,
                    P0,
                    "Birgi, God of Storytelling",
                    Zone::Battlefield,
                )?;
                put_n(&mut sc, db, P0, "Grizzly Bears", Zone::Battlefield, 4)?;
                put(&mut sc, db, P0, "Sprout Swarm", Zone::Hand)?;
                Some(finish(sc))
            },
            tap: NOTHING,
            next: |s| cast(s, Zone::Hand, "Sprout Swarm"),
            begins: |_| true,
            by_hand: |s| {
                if !matches!(s.waiting_for, WaitingFor::ManaPayment { .. }) {
                    return None;
                }
                let pays = (s.players[0].mana_pool.units())
                    .filter(|unit| unit.is_convoke_payment())
                    .count();
                let creature = (s.battlefield.iter().copied())
                    .filter(|id| {
                        let object = &s.objects[id];
                        !object.tapped
                            && object.is_convoke_eligible(P0)
                            && (pays > 0 || object.name == "Grizzly Bears")
                    })
                    .min();
                Some(match creature {
                    Some(object_id) if pays < 5 => GameAction::TapForConvoke {
                        object_id,
                        mana_type: if pays == 0 {
                            ManaType::Green
                        } else {
                            ManaType::Colorless
                        },
                    },
                    _ => GameAction::PassPriority,
                })
            },
            score: |_, a| {
                accepts(a) + i32::from(matches!(a, GameAction::DecideOptionalCost { index: 0 }))
            },
            gain: &[(ManaType::Red, 1)],
        }
        .leaves_what_its_shown_payments_make();
    }

    /// CR 118.12: Gravecrawler is sacrificed to Phyrexian Altar for {U} and cast again, with two
    /// Pitiless Plunderers' Treasures; Vigil for the Lost ("Whenever a creature you control dies,
    /// you may pay {X}. If you do, you gain X life.") is paid {1} each time, in no object's name.
    #[test]
    fn an_amount_paid_by_choice_is_paid_as_it_was_shown() {
        let vigil = ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                put_n(&mut sc, db, P0, "Pitiless Plunderer", Zone::Battlefield, 2)?;
                for card in [
                    "Phyrexian Altar",
                    "Vigil for the Lost",
                    "Diregraf Ghoul",
                    "Gravecrawler",
                ] {
                    put(&mut sc, db, P0, card, Zone::Battlefield)?;
                }
                Some(finish(sc))
            },
            tap: NOTHING,
            next: |s| match on_bf(s, "Gravecrawler").is_empty() {
                true => cast(s, Zone::Graveyard, "Gravecrawler"),
                false => ab(s, "Phyrexian Altar", is_mana),
            },
            begins: |s| !on_bf(s, "Gravecrawler").is_empty(),
            by_hand: |s| {
                (idle(s) && on_bf(s, "Gravecrawler").is_empty() && on_bf(s, "Treasure").len() >= 2)
                    .then(|| ab(s, "Treasure", is_mana))
                    .flatten()
            },
            score: |s, a| {
                let sacrifice = matches!(s.waiting_for, WaitingFor::PayCost { .. });
                accepts(a)
                    + chooses_color(a, ManaType::Blue)
                    + i32::from(sacrifice) * names_card(s, a, "Gravecrawler")
                    + i32::from(matches!(a, GameAction::SubmitPayAmount { amount: 1 }))
            },
            gain: &[(ManaType::Blue, 1)],
        };
        let offer = vigil.offered(Taps::ByPayment);
        let saved = serde_json::to_string(&offer).expect("saved");
        assert!(
            saved.contains(r#""place":{"source":null,"payer":0"#),
            "the offer holds the payment of {{X}}"
        );
        vigil.adds_up(&offer);
    }

    /// Kinnan, Bonder Prodigy adds a fourth {C} to the Monolith's three. The first payment of {3}
    /// taps a Wastes, which nothing untaps, so a take pays as the same plays by hand do.
    #[test]
    fn a_take_whose_payment_cannot_be_made_again_pays_as_play_by_hand_does() {
        let kinnan = ManaLoop {
            board: |db| {
                let mut sc = scenario(db, 30)?;
                put(&mut sc, db, P0, "Kinnan, Bonder Prodigy", Zone::Battlefield)?;
                put(&mut sc, db, P0, "Basalt Monolith", Zone::Battlefield)?;
                put_n(&mut sc, db, P0, "Wastes", Zone::Battlefield, 2)?;
                Some(finish(sc))
            },
            tap: NOTHING,
            next: |s| ab(s, "Basalt Monolith", nonmana),
            begins: |_| true,
            by_hand: NOTHING,
            score: |s, a| {
                names_card(s, a, "Basalt Monolith") + chooses_color(a, ManaType::Colorless)
            },
            gain: &[(ManaType::Colorless, 1)],
        };
        let offer = kinnan.offered(Taps::ByPayment);
        for n in [1, 2, 3, 9, 30] {
            let take = responded(&offer, n as u32, ShortcutResponse::Accept);
            let by_hand = kinnan.made(Taps::ByPayment, &offer, n);
            assert_eq!(colors(take.state()), by_hand, "{n} by hand");
        }
    }

    /// A stated limit: the Lantern and the Relic are tapped for {R}{R} before the Scepter is used
    /// and the Ring in response, and the offered period begins after the first of those taps. A
    /// repetition is then shown one {R} too few, and gains {R} where the same plays by hand gain
    /// {C}{C}.
    #[test]
    fn limit_a_source_tapped_before_the_offered_period_is_not_tapped_by_its_take() {
        let mut ring = scepter_loop(
            |db| scepter(db, &["Sol Ring", "Chromatic Lantern", "Coalition Relic"]),
            |s| {
                (idle(s) && use_scepter(s).is_some())
                    .then(|| {
                        ["Chromatic Lantern", "Coalition Relic"]
                            .iter()
                            .find_map(|rock| tap_for_mana(s, rock))
                    })
                    .flatten()
                    .or_else(|| in_response(s, &["Sol Ring"]))
            },
            &[(ManaType::Red, 1)],
        );
        ring.score = |s, a| reversal(s, a) + chooses_color(a, ManaType::Red);
        ring.leaves_what_its_shown_payments_make();
    }

    /// CR 605.3a: Pentad Prism ("Remove a charge counter from this artifact: Add one mana of any
    /// color.") needs neither to untap nor to enter to be used again, and no payment uses it by
    /// itself.
    #[test]
    fn a_payment_leaves_a_mana_ability_without_a_tap_to_its_player() {
        for lands in [0, 1] {
            let mut sc = scenario(db(), 30).expect("the board");
            let prism = put(&mut sc, db(), P0, "Pentad Prism", Zone::Battlefield).expect("a card");
            put_n(&mut sc, db(), P0, "Wastes", Zone::Battlefield, lands).expect("a card");
            put(&mut sc, db(), P0, "Sol Ring", Zone::Hand).expect("a card");
            let mut runner = finish(sc);
            let charge = CounterType::Generic("charge".to_string());
            (runner.state_mut().objects.get_mut(&prism).expect("placed"))
                .counters_mut(Reader::Outside)
                .insert(charge.clone(), 2);
            let ring = cast(runner.state(), Zone::Hand, "Sol Ring").expect("in hand");
            let _ = runner.act(ring);
            for _ in 0..4 {
                if holds_priority(runner.state()) && runner.state().stack.is_empty() {
                    break;
                }
                let _ = runner.act(GameAction::PassPriority);
            }
            let state = runner.state();
            assert_eq!(on_bf(state, "Sol Ring").len(), lands, "{lands} Wastes");
            let left = state.objects[&prism].counters(Reader::Outside).get(&charge);
            assert_eq!(left, Some(&2), "{lands} Wastes");
        }
    }

    /// CR 733.2c: Basalt Monolith ("{T}: Add {C}{C}{C}.", "{3}: Untap this artifact.") and Rings
    /// of Brighthearth (its copy for {2}) offered at three {C} and taken 1000 times.
    #[test]
    fn a_thousand_basalt_monolith_repetitions_leave_a_thousand_more_colorless() {
        let offer = row_offer("Basalt Monolith + Rings of Brighthearth");
        assert_eq!(mana(&offer, ManaType::Colorless), 3);
        let take = responded(&offer, 1000, ShortcutResponse::Accept);
        assert_eq!(mana(take.state(), ManaType::Colorless), 1003);
    }
}
