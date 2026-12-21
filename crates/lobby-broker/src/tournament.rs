//! `TournamentManager` — the pure, WASM-safe tournament core.
//!
//! Functional core, no shell: every method here is a pure function of
//! `(&self`/`&mut self, .., env: &impl BrokerEnv)`. No tokio, no axum, no
//! `SystemTime::now()`, no `rand` — wall-clock time and token minting are
//! injected through [`BrokerEnv`] exactly the way [`crate::lobby`] already
//! does, so the identical logic runs in the native `phase-server` shell and a
//! Cloudflare Durable Object (WASM).
//!
//! Scope: this module is PR 1 of the tournament-organizer design
//! (`docs/proposals/tournament-organizer/PLAN.md` §4) — the algorithm and
//! state machine only. Deliberately absent, and deliberately NOT worked
//! around here:
//!
//! * No `Outbound`/`LobbyServerMessage` anywhere. [`TournamentManager::check_expired`]
//!   returns plain domain data ([`TournamentExpiryEvent`]), mirroring
//!   [`crate::lobby::LobbyManager::check_expired`]'s plain `Vec<String>`;
//!   wrapping those into outbounds is `Broker::reap_expired`'s job (PR 2),
//!   the same split that already exists for lobby games.
//! * No `Broker`/`ConnState`/protocol changes — PR 2.
//! * No worker shell or frontend — PR 3/4.
//!
//! Rules provenance. Two documents are cited throughout:
//! * **MTR** — the *Magic Tournament Rules* (Wizards of the Coast), the
//!   official document, cited by section (`MTR §2.1`, `MTR Appendix C/E`).
//! * **MSTR** — the *Multiplayer Addendum to the Magic Tournament Rules*, an
//!   **unofficial, independent-judge-authored** convention this design
//!   deliberately adopts because the official MTR has no
//!   multiplayer-pairing/scoring section at all. It is cited by name only:
//!   the source is continuous prose/tables, not numbered rule text, so there
//!   is no section number to cite (`RESEARCH.md` §13). It is never presented
//!   as Wizards policy.
//!
//! Neither is the Comprehensive Rules, so nothing in this file carries a
//! `CR` annotation: tournament administration (pairings, match points,
//! tiebreakers, byes, drops, retention) is not CR-governed game logic.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use engine::starter_decks::DeckData;
use engine::types::format::GameFormat;
pub use engine::types::match_config::MatchType;

use crate::env::BrokerEnv;

// ---------------------------------------------------------------------------
// Lifecycle windows
// ---------------------------------------------------------------------------

/// A `Registration`-status tournament nobody has started is reaped after this
/// many seconds of inactivity — the same 300-second window the existing lobby
/// reaper already uses (`broker.reap_expired(300, &SysEnv)`), because an
/// abandoned registration is the same shape of staleness.
pub const REGISTRATION_TIMEOUT_SECS: u64 = 300;

/// An `InProgress` tournament with no activity for this long is transitioned
/// to [`TournamentStatus::Abandoned`] (record and history preserved — only the
/// "still live" status ends). Seven days comfortably exceeds any real
/// multi-round event's between-round gaps. System default, deliberately NOT
/// organizer-overridable: this is server hygiene, not a tournament rule.
pub const IN_PROGRESS_ABANDON_SECS: u64 = 7 * 24 * 60 * 60;

/// A terminal (`Completed`/`Abandoned`) tournament is deleted outright this
/// long after it reached that state — long enough to look up final standings
/// after the fact, bounded enough that the in-memory map doesn't grow forever.
pub const TERMINAL_RETENTION_SECS: u64 = 30 * 24 * 60 * 60;

/// How long a freshly minted [`TournamentCredential`] is accepted, in
/// milliseconds. Derived from [`IN_PROGRESS_ABANDON_SECS`] so the two cannot
/// drift apart: a credential stays valid for exactly as long as the event it
/// authorizes can stay live.
///
/// An earlier 12-hour value was shorter than a real event's *between-round*
/// gaps — [`IN_PROGRESS_ABANDON_SECS`]'s own doc notes seven days "comfortably
/// exceeds any real multi-round event's between-round gaps." That left an
/// organizer who paired round 1 on Friday evening and returned Saturday holding
/// a credential that could neither authorize an action nor be renewed (renewal
/// refuses an already-expired credential — see
/// [`TournamentManager::renew_credential`]), stranding a live event until the
/// reaper abandoned it a week later. Tying the credential window to the abandon
/// window closes that gap by construction: a credential only lapses once the
/// event itself is eligible to be reaped, never during a normal between-round
/// gap. Rotation ([`TournamentManager::renew_credential`], available while the
/// credential is still live) refreshes the window for a genuinely active event.
pub const TOURNAMENT_CREDENTIAL_TTL_MS: u64 = IN_PROGRESS_ABANDON_SECS * 1000;

// ---------------------------------------------------------------------------
// Bearer credentials
// ---------------------------------------------------------------------------

/// Which authority tier a credential carries. The same axis
/// [`TournamentMeta::organizer_token`] and [`TournamentPlayer::player_token`]
/// already divide the model along, named once so
/// [`TournamentManager::renew_credential`] can be one entry point rather than
/// two sibling `renew_organizer_*` / `renew_player_*` methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TournamentRole {
    Organizer,
    Player,
}

/// Why a presented secret was, or was not, accepted by a
/// [`TournamentCredential`].
///
/// Three arms rather than a `bool` for the same reason [`ReportGate`] carries
/// a reason: `Expired` and `Mismatch` are different situations for the caller,
/// and only the first of them is recoverable by rotation. Telling them apart
/// leaks nothing — `Expired` is reachable only by a caller who already
/// presented the exact stored secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialVerdict {
    /// The secret matches and the credential has not expired.
    Accepted,
    /// The secret matches, but `now_ms` has reached the expiry instant.
    Expired,
    /// The secret does not match.
    Mismatch,
}

/// The plaintext half of a freshly minted or rotated credential: the secret to
/// hand its owner, and the instant that secret stops being accepted.
///
/// A named pair rather than a bare `(String, u64)` because both members are
/// opaque scalars a positional tuple would let a caller swap silently. It is
/// also the *only* way either value leaves [`TournamentCredential`] —
/// deliberately, see that type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MintedCredential {
    pub secret: String,
    pub expires_at_ms: u64,
}

/// The result of [`TournamentCredential::renew`]. `Minted` and `Replayed` both
/// carry the secret to relay to the holder; they are kept distinct so the
/// caller (and tests) can tell a fresh rotation from an idempotent lost-reply
/// recovery, even though the broker relays either identically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenewOutcome {
    /// A fresh secret was minted; the authority advanced. Reached only by
    /// presenting the live current secret.
    Minted(MintedCredential),
    /// The last rotation was replayed: the already-committed current secret is
    /// returned unchanged. Reached by presenting that rotation's superseded
    /// secret together with its nonce.
    Replayed(MintedCredential),
    /// The presented secret matched but the credential has expired.
    Expired,
    /// The presented secret is neither the current secret nor a replayable
    /// superseded-secret + nonce pair.
    Mismatch,
}

/// The read-only classification [`TournamentCredential::renew_kind`] returns:
/// what a renewal *would* do, with no minted secret and no mutation. Distinct
/// from [`RenewOutcome`] because a probe cannot (and must not) mint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenewKind {
    /// `presented` is the live current secret: a renewal would mint.
    Mintable,
    /// `presented`+`nonce` match the last rotation: a renewal would replay.
    Replayable,
    /// `presented` is recognised (current, or the replay pair) but expired.
    Expired,
    /// `presented` is not recognised.
    Mismatch,
}

/// The record of the LAST rotation, kept so a lost renewal reply can be
/// recovered by an idempotent REPLAY rather than by minting a second credential.
///
/// When [`TournamentCredential::renew`] rotates the current secret to a fresh
/// one, it records the secret it *superseded* alongside the client-minted
/// `nonce` that drove the rotation. If that rotation's reply is lost, the client
/// retries with the SAME `nonce` and the SAME (now-superseded) secret; the
/// broker recognises the pair and returns the already-committed current secret
/// again — no second mint, no change of authority.
///
/// **This is what makes recovery safe against takeover.** A superseded secret
/// can NEVER mint a new primary; it can only replay the one rotation it was the
/// input to, and only when accompanied by that rotation's nonce. A holder of a
/// merely-stolen superseded secret (without the nonce, or with a fresh one)
/// gets [`CredentialVerdict::Mismatch`] — it cannot obtain a fresh credential
/// and cannot invalidate the legitimate holder's current one. The nonce is
/// compared in constant time, like the secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotationRecord {
    superseded_secret: String,
    nonce: String,
}

/// One tournament bearer credential: the secret, and the instant it stops
/// being accepted.
///
/// A newtype-with-expiry rather than a bare `String` so that "a token" and "a
/// token that is still valid" cannot be confused at a call site — the same
/// reason [`crate::protocol::TournamentRequestId`] is a newtype rather than a
/// second bare integer beside [`PairingId`]. Expiry is checked against the
/// injected [`BrokerEnv`] clock, never `SystemTime`, so the identical logic
/// runs in the native shell and the Durable Object.
///
/// **All fields are private and none has an accessor.** The plaintext secret
/// and the expiry leave this type exactly twice — in the [`MintedCredential`]
/// that [`Self::mint`] and [`Self::renew`] return; afterwards the only question
/// anyone may ask is [`Self::verdict`] (or its [`Self::accepts`] shorthand).
/// That is what makes this a single authority rather than a struct with a policy
/// bolted beside it: no call site can spell a plaintext `==` against the secret,
/// and none can forget the expiry conjunct.
///
/// **The expiry boundary is EXCLUSIVE.** [`Self::accepts`] is `true` while
/// `now_ms < expires_at_ms` and `false` at `now_ms == expires_at_ms`: the
/// instant named by `expires_at_ms` is the first instant the credential is
/// refused, not the last it is accepted.
///
/// **Only the current secret authorizes.** [`Self::verdict`] accepts the current
/// secret alone. A superseded secret is NOT accepted for actions; its sole
/// remaining power is to REPLAY the one rotation it fed, via [`Self::renew`] with
/// the matching nonce — see [`RotationRecord`]. That is what makes a lost-reply
/// recovery safe: it can never become a fresh authority.
#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct TournamentCredential {
    secret: String,
    expires_at_ms: u64,
    /// The last rotation's record, enabling idempotent replay of a lost renewal
    /// reply. `None` until the first [`Self::renew`] rotation; overwritten by
    /// each subsequent one (only the most recent rotation is replayable).
    last_rotation: Option<RotationRecord>,
}

impl TournamentCredential {
    /// Mint a fresh credential valid for [`TOURNAMENT_CREDENTIAL_TTL_MS`] from
    /// the injected clock's current instant.
    ///
    /// Returns the stored credential alongside the [`MintedCredential`] the
    /// caller must relay to its owner — the one and only egress for the secret
    /// and the expiry.
    pub fn mint(env: &impl BrokerEnv) -> (Self, MintedCredential) {
        let secret = env.new_token();
        let expires_at_ms = env.now_ms() + TOURNAMENT_CREDENTIAL_TTL_MS;
        (
            Self {
                secret: secret.clone(),
                expires_at_ms,
                last_rotation: None,
            },
            MintedCredential {
                secret,
                expires_at_ms,
            },
        )
    }

    /// Renew the credential, either MINTING a fresh secret (when `presented` is
    /// the live current secret) or idempotently REPLAYING the last rotation (when
    /// `presented` is the secret that rotation superseded and `nonce` matches it).
    ///
    /// The two paths are what make a lost renewal reply recoverable WITHOUT
    /// letting a superseded secret become a fresh authority:
    ///
    /// - **Mint** — `presented` is the current secret and not expired. A new
    ///   secret is minted, the outgoing secret is recorded in [`RotationRecord`]
    ///   beside `nonce`, and the credential advances. Returns
    ///   [`RenewOutcome::Minted`]. This is the only path that changes the
    ///   authority, and it requires the CURRENT secret.
    /// - **Replay** — `presented` matches the recorded superseded secret AND
    ///   `nonce` matches the recorded nonce. The already-committed current secret
    ///   is returned unchanged ([`RenewOutcome::Replayed`]); nothing is minted and
    ///   the authority does not move. This is the retry a client runs when its
    ///   first rotation's reply was lost: same nonce, same (now-superseded) token,
    ///   same secret back.
    /// - Anything else — a superseded secret with a wrong/absent nonce, an
    ///   unrelated secret, or an expired credential — mints nothing and returns
    ///   [`RenewOutcome::Mismatch`]/[`RenewOutcome::Expired`]. A merely-stolen
    ///   superseded secret therefore can neither mint nor receive a credential.
    ///
    /// Both secret and nonce are compared in constant time.
    pub fn renew(&mut self, presented: &str, nonce: &str, env: &impl BrokerEnv) -> RenewOutcome {
        let now_ms = env.now_ms();
        match self.renew_kind(presented, nonce, now_ms) {
            // Mint path: only the live current secret rotates the authority.
            RenewKind::Mintable => {
                let secret = env.new_token();
                let expires_at_ms = now_ms + TOURNAMENT_CREDENTIAL_TTL_MS;
                let superseded = std::mem::replace(&mut self.secret, secret.clone());
                self.expires_at_ms = expires_at_ms;
                // Only a NON-EMPTY nonce yields a replayable record. An empty
                // nonce (an omitted/`#[serde(default)]` field, or a nonce-less
                // client) mints but records nothing — otherwise the record would
                // be `(superseded, "")` and anyone holding the superseded secret
                // could recover the new one by omitting the nonce, which is the
                // very takeover the nonce exists to prevent. A prior record is
                // cleared so a superseded secret cannot replay across this mint.
                self.last_rotation = if nonce.is_empty() {
                    None
                } else {
                    Some(RotationRecord {
                        superseded_secret: superseded,
                        nonce: nonce.to_owned(),
                    })
                };
                RenewOutcome::Minted(MintedCredential {
                    secret,
                    expires_at_ms,
                })
            }
            // Replay path: the superseded input to the last rotation, with its
            // nonce, recovers the already-committed current secret. No mint, no
            // advance — the returned secret IS the current one.
            RenewKind::Replayable => RenewOutcome::Replayed(MintedCredential {
                secret: self.secret.clone(),
                expires_at_ms: self.expires_at_ms,
            }),
            RenewKind::Expired => RenewOutcome::Expired,
            RenewKind::Mismatch => RenewOutcome::Mismatch,
        }
    }

    /// Read-only classification of what [`Self::renew`] would do for
    /// `(presented, nonce)` at `now_ms`, WITHOUT minting or mutating.
    ///
    /// Its reason for existing is the player-credential scan in
    /// [`TournamentManager::renew_credential`]: resolving which entrant owns a
    /// presented token needs a read-only probe before taking the `&mut` borrow to
    /// actually renew, and — critically — a REPLAY presents a superseded secret,
    /// which [`Self::verdict`] reports as [`CredentialVerdict::Mismatch`], so the
    /// scan cannot use `verdict` alone or it would fail to attribute a lost-reply
    /// retry to its owner. Both secret and nonce are compared in constant time.
    pub fn renew_kind(&self, presented: &str, nonce: &str, now_ms: u64) -> RenewKind {
        match self.verdict(presented, now_ms) {
            CredentialVerdict::Accepted => return RenewKind::Mintable,
            CredentialVerdict::Expired => return RenewKind::Expired,
            // Not the current secret — consider the replay record.
            CredentialVerdict::Mismatch => {}
        }
        // An empty nonce never replays. A non-empty-nonce mint is the only thing
        // that records a replay record (see `renew`), so `record.nonce` is always
        // non-empty; this guard is the belt-and-suspenders half that makes the
        // "empty nonce cannot recover a bearer" invariant hold at BOTH the record
        // and the match, independent of how the record was written.
        if !nonce.is_empty() {
            if let Some(record) = &self.last_rotation {
                if constant_time_eq(record.superseded_secret.as_bytes(), presented.as_bytes())
                    && constant_time_eq(record.nonce.as_bytes(), nonce.as_bytes())
                {
                    return if now_ms >= self.expires_at_ms {
                        RenewKind::Expired
                    } else {
                        RenewKind::Replayable
                    };
                }
            }
        }
        RenewKind::Mismatch
    }

    /// Compare `presented` against the stored secret and the expiry, in that
    /// order.
    ///
    /// The comparison is CONSTANT-TIME over the secret's bytes and runs
    /// unconditionally before the expiry is consulted, so neither the verdict's
    /// arm nor its timing reveals how much of a wrong secret was right. An
    /// empty `presented` can never match: stored secrets come from
    /// [`BrokerEnv::new_token`] and are never empty, and the length check below
    /// refuses the mismatch outright.
    ///
    /// The empty-secret rejection is made EXPLICIT here rather than left to the
    /// `new_token()`-is-never-empty invariant: an empty stored or presented
    /// secret is a mismatch unconditionally, so a regression in the minting
    /// invariant cannot turn `verdict` into an authorizer of the empty string.
    /// The check is length-only (already public via the length branch in
    /// `constant_time_eq`), so it adds no secret-dependent timing.
    pub fn verdict(&self, presented: &str, now_ms: u64) -> CredentialVerdict {
        if self.secret.is_empty() || presented.is_empty() {
            return CredentialVerdict::Mismatch;
        }
        // Only the CURRENT secret authorizes. A superseded secret is never
        // accepted here — its sole residual power is an idempotent replay through
        // [`Self::renew`] with the matching nonce, which mints nothing.
        if !constant_time_eq(self.secret.as_bytes(), presented.as_bytes()) {
            return CredentialVerdict::Mismatch;
        }
        // Exclusive boundary — see this type's doc comment. `>=`, not `>`.
        if now_ms >= self.expires_at_ms {
            return CredentialVerdict::Expired;
        }
        CredentialVerdict::Accepted
    }

    /// [`Self::verdict`] collapsed to the one question most call sites ask.
    pub fn accepts(&self, presented: &str, now_ms: u64) -> bool {
        self.verdict(presented, now_ms) == CredentialVerdict::Accepted
    }

    /// Build a credential around a caller-chosen secret and expiry.
    ///
    /// **Test-only and `cfg`-gated deliberately.** Fixtures need a RECOGNIZABLE
    /// secret — the leak assertions in `crate::protocol`'s tests search the
    /// serialized bytes for the literal value, which a counter from
    /// [`BrokerEnv::new_token`] would make a far weaker needle — and they need
    /// an expiry they choose rather than one the clock hands them. Gating it
    /// keeps that convenience from becoming a production back door around
    /// [`Self::mint`]: a real credential's secret must come from
    /// [`BrokerEnv::new_token`] and its expiry from the injected clock, never
    /// from a literal at a call site.
    #[cfg(test)]
    pub(crate) fn from_parts(secret: impl Into<String>, expires_at_ms: u64) -> Self {
        Self {
            secret: secret.into(),
            expires_at_ms,
            last_rotation: None,
        }
    }
}

/// Equality over a credential is equality over a *secret*, so it is answered
/// with the same constant-time comparison [`TournamentCredential::verdict`]
/// uses rather than the byte-wise short-circuit `derive(PartialEq)` would
/// generate. Nothing in this crate authorizes through `==` — [`
/// TournamentCredential::verdict`] is the single authority for that — but
/// [`TournamentPlayer`] derives `PartialEq` for test and snapshot comparisons,
/// so the derive would exist whether or not anyone meant it to.
impl PartialEq for TournamentCredential {
    fn eq(&self, other: &Self) -> bool {
        // Equality is over the current secret and its expiry — a credential's
        // identity — not the transient replay record beside it.
        self.expires_at_ms == other.expires_at_ms
            && constant_time_eq(self.secret.as_bytes(), other.secret.as_bytes())
    }
}

/// Length-checked, branch-free byte comparison. Mirrors `phase-server`'s
/// `tokens_match`, which the same repo already uses for the admin bearer —
/// duplicated here rather than imported because this crate is WASM-safe and
/// deliberately depends on nothing above it.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// MatchArity
// ---------------------------------------------------------------------------

/// Number of players seated at one pairing. `HEAD_TO_HEAD` (2) is
/// Standard/Modern/etc. Swiss; `COMMANDER_POD` (4) is the common Commander
/// pod size per MSTR. Chosen once at creation and immutable for the
/// tournament's lifetime — re-sizing pods mid-event would invalidate
/// standings already computed against the old size.
///
/// This is a parameterization axis, not a format enum: pairing, scoring and
/// tiebreak-order selection are all functions of `MatchArity` rather than
/// forked per format.
///
/// The field is private; construction goes through [`MatchArity::new`], never
/// a bare tuple-struct literal or an unvalidated deserialize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct MatchArity(u8);

impl MatchArity {
    /// One-versus-one: the MTR's own (and this engine's) default shape.
    pub const HEAD_TO_HEAD: MatchArity = MatchArity(2);
    /// The standard Commander pod size per MSTR.
    pub const COMMANDER_POD: MatchArity = MatchArity(4);

    /// Validated construction. Rejects `0`/`1` (a pairing needs at least two
    /// seats to pair anyone) and caps at `128`, the largest `n` for which the
    /// MSTR win-point formula `2n - 1` still fits `u8` (`2*128-1 == 255`).
    ///
    /// `#[serde(try_from = "u8")]` routes wire deserialization through this
    /// same constructor, so a malformed payload is rejected at the
    /// deserialization boundary rather than discovered broken later inside
    /// pairing/scoring logic.
    pub fn new(n: u8) -> Result<Self, String> {
        if n < 2 {
            return Err(format!(
                "MatchArity must be at least 2 (a pairing needs >=2 seats), got {n}"
            ));
        }
        if n > 128 {
            return Err(format!(
                "MatchArity {n} exceeds 128 - win_points (2n-1) would overflow u8"
            ));
        }
        Ok(MatchArity(n))
    }

    /// The seat count as a plain `u8`.
    pub fn get(self) -> u8 {
        self.0
    }

    /// Seats in a *short* pod — one fewer than a full pod. At
    /// `HEAD_TO_HEAD` this is `1`, which is a bye rather than a pod; callers
    /// must treat a one-player pairing as [`PairingOutcome::Bye`].
    pub fn short_pod_size(self) -> u8 {
        self.0 - 1
    }
}

impl TryFrom<u8> for MatchArity {
    type Error = String;
    fn try_from(n: u8) -> Result<Self, Self::Error> {
        Self::new(n)
    }
}

impl From<MatchArity> for u8 {
    fn from(arity: MatchArity) -> u8 {
        arity.0
    }
}

// ---------------------------------------------------------------------------
// ScoringPolicy
// ---------------------------------------------------------------------------

/// Tournament match-point scoring. MSTR generalizes MTR §2.1's 3/1/0 to a
/// single formula: `win_points = 2n - 1` for pod size `n` — at `n = 2` that
/// collapses to exactly 3, so this is the same rule as MTR's, not a fork of
/// it. Organizer-overridable at creation for communities running variant
/// conventions.
///
/// Lives in `lobby-broker` and never touches `GameState`: match points and
/// standings are a multi-game event concept the engine crate has no notion of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawScoringPolicy", into = "RawScoringPolicy")]
pub struct ScoringPolicy {
    win_points: u8,
    draw_points: u8,
    loss_points: u8,
}

/// Plain (de)serialization target for [`ScoringPolicy`]'s `try_from`/`into`
/// boundary — the same pattern [`MatchArity`] uses via `try_from = "u8"`,
/// generalized to a three-field struct. It must derive `Serialize` as well as
/// `Deserialize`: `#[serde(into = "RawScoringPolicy")]` generates a
/// `Serialize` impl for `ScoringPolicy` that converts to this type and
/// serializes *that*.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RawScoringPolicy {
    pub win_points: u8,
    pub draw_points: u8,
    pub loss_points: u8,
}

impl ScoringPolicy {
    /// Validated construction. `win_points == 0` is rejected because it is
    /// the tiebreak floor's denominator ([`ScoringPolicy::tiebreak_floor`]);
    /// zero would reach an infinite floor instead of being caught at the
    /// boundary where organizer-supplied configuration enters the broker.
    ///
    /// No ordering is imposed between the three values: organizer overrides
    /// are explicitly supported (some communities score draws as 0), and a
    /// stricter rule would need its own cited requirement rather than being
    /// an implicit side effect of this one.
    pub fn new(win_points: u8, draw_points: u8, loss_points: u8) -> Result<Self, String> {
        if win_points == 0 {
            return Err(
                "win_points must be non-zero - used as the tiebreak floor's denominator"
                    .to_string(),
            );
        }
        Ok(Self {
            win_points,
            draw_points,
            loss_points,
        })
    }

    pub fn win_points(&self) -> u8 {
        self.win_points
    }
    pub fn draw_points(&self) -> u8 {
        self.draw_points
    }
    pub fn loss_points(&self) -> u8 {
        self.loss_points
    }

    /// MSTR-derived default: `2n - 1` match points for a win. At
    /// `HEAD_TO_HEAD` this is exactly MTR §2.1's 3/1/0.
    ///
    /// [`MatchArity::new`] already caps arity at 128, so the *final* value is
    /// always in `3..=255` — but the *intermediate* `2 * n` is not
    /// (`2 * 128 == 256` overflows `u8` before the subtraction runs, even
    /// though the post-subtraction `255` would have fit). Computed in `u16`
    /// and converted down with a checked conversion, never a bare `as` cast
    /// that would silently truncate if the arity bound ever changed.
    pub fn default_for_arity(arity: MatchArity) -> Self {
        let n = u16::from(arity.get());
        let win_points = u8::try_from(2 * n - 1)
            .expect("MatchArity::new caps arity at 128, so 2n-1 always fits u8");
        Self {
            win_points,
            draw_points: 1,
            loss_points: 0,
        }
    }

    /// The shared tiebreak floor, `1 / win_points`. MTR's 1v1 floor of 0.33
    /// and MSTR's 4-player-pod floor of ~0.14 are the same formula with a
    /// different plug-in value (`1/3` and `1/7`), so the floor needs no arity
    /// branch at all — only the tiebreak *order* is arity-selected.
    pub fn tiebreak_floor(&self) -> f64 {
        1.0 / f64::from(self.win_points)
    }
}

impl TryFrom<RawScoringPolicy> for ScoringPolicy {
    type Error = String;
    fn try_from(raw: RawScoringPolicy) -> Result<Self, String> {
        Self::new(raw.win_points, raw.draw_points, raw.loss_points)
    }
}

impl From<ScoringPolicy> for RawScoringPolicy {
    fn from(policy: ScoringPolicy) -> Self {
        Self {
            win_points: policy.win_points,
            draw_points: policy.draw_points,
            loss_points: policy.loss_points,
        }
    }
}

impl Default for ScoringPolicy {
    /// MTR §2.1, equivalently `default_for_arity(MatchArity::HEAD_TO_HEAD)`.
    fn default() -> Self {
        Self::default_for_arity(MatchArity::HEAD_TO_HEAD)
    }
}

// ---------------------------------------------------------------------------
// Status / bracket shape
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TournamentStatus {
    /// Created, accepting joins, no round generated yet.
    Registration,
    /// At least one round has been generated.
    InProgress,
    /// Organizer-initiated stop via
    /// [`TournamentManager::complete_tournament`], standings frozen — a
    /// trustworthy final result in the one sense the engine can guarantee:
    /// *every pairing that exists has a resolved outcome* (reported,
    /// forfeited, or a bye), so no reported match is missing from the
    /// standings. It does **not** promise that every scheduled round ran —
    /// round count is an overridable recommendation
    /// ([`default_total_rounds`]), and an organizer may stop early once the
    /// current round is settled (see `complete_tournament`'s own rationale).
    /// `current_round < total_rounds()` is therefore a legal shape for a
    /// `Completed` event, and clients must not read this status as "the full
    /// scheduled event was played". The comparison is against a schedule that
    /// no longer moves once the event starts — an unset override resolves
    /// through [`TournamentMeta::resolved_total_rounds`], latched at round 1 —
    /// so a short `Completed` event genuinely ended early rather than having
    /// its target quietly recomputed downward by a drop.
    Completed,
    /// Reached only via [`TournamentManager::check_expired`]'s 7-day
    /// inactivity transition, never organizer-initiated. Distinct from
    /// `Completed`: an abandoned event's final round(s) may still have
    /// `Pending` pairings, so its standings reflect whatever was reported
    /// before activity stopped, not a guaranteed-complete result. Kept as its
    /// own status specifically so clients can display that distinction.
    Abandoned,
}

impl TournamentStatus {
    /// Terminal statuses stop accepting mutations and start the 30-day
    /// retention clock.
    pub fn is_terminal(self) -> bool {
        match self {
            TournamentStatus::Registration | TournamentStatus::InProgress => false,
            TournamentStatus::Completed | TournamentStatus::Abandoned => true,
        }
    }
}

/// One tournament-scoped gated action, as an axis rather than three sibling
/// `can_start` / `can_end` / `can_drop` booleans.
///
/// Three sibling `bool`s would be CLAUDE.md's sibling-cluster smell exactly —
/// they share a name root, differ only in a label, and a fourth action later
/// would make it four fields on every carrier. One typed axis plus a
/// `BTreeSet` says the same thing, extends by one variant, and makes a
/// consumer's missing arm a compile error.
///
/// Reporting is deliberately absent: its gate is *pairing*-scoped and varies
/// row by row, so it lives on [`ReportGate`] instead. See
/// [`TournamentMeta::open_actions`] for the authority and
/// [`TournamentMeta::report_gate`] for its per-pairing counterpart.
///
/// `Ord` is derived so a [`BTreeSet`] of these has a stable, deterministic
/// serialization order — the wire frame must not vary run to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TournamentAction {
    /// [`TournamentManager::generate_pairings`].
    StartRound,
    /// [`TournamentManager::complete_tournament`].
    EndTournament,
    /// [`TournamentManager::drop_player`].
    Drop,
}

/// Whether this manager would accept a report for one pairing from a
/// correctly credentialed, seated, non-dropped entrant — i.e. every conjunct
/// of [`TournamentManager::report_result`]'s gate that does not depend on WHO
/// is asking.
///
/// Viewer-independent by construction, which is what makes it safe on a frame
/// fanned out to every subscriber. The authorization conjuncts (the broker's
/// token and `dropped` checks, and its seat check) are deliberately NOT folded
/// in here and cannot be: that frame has one payload for all viewers.
///
/// Carries the REASON, not a `bool`, so a client can say why a control is
/// absent and so a new refusal arm is a compile error at every consumer rather
/// than a silently-flipped boolean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReportGate {
    /// A report would proceed to [`validate_match_result`].
    Open,
    /// The tournament is no longer running
    /// ([`TournamentStatus::is_terminal`]).
    TournamentNotRunning,
    /// Server-assigned bye — nothing was played, so there is no result to
    /// report.
    Bye,
    /// Server-assigned forfeit, from [`TournamentManager::drop_player`]'s
    /// auto-settlement. Permanent once assigned.
    Forfeit,
    /// The pairing is being played on a server-hosted, server-authoritative
    /// table (see [`TournamentMeta::hosted`]). A client `ReportMatchResult` is
    /// **refused** — the only writer is the server's own game-over handoff via
    /// [`TournamentManager::report_result_system`], because a seated player must
    /// not be able to assert a hosted outcome (a UI that merely hides the report
    /// button is not an authorization control). Viewer-independent like every
    /// other arm: the wire `PairingView` carries it, so the client knows to
    /// expect an auto-launched game and hide manual reporting.
    Hosted,
}

/// Who is asking [`TournamentManager::report_result`] to write an outcome.
///
/// The gate itself ([`TournamentMeta::report_gate`]) stays viewer-independent —
/// it answers "is this pairing reportable?", not "may this caller report?". This
/// enum is the one WHO-dependent conjunct, and it exists so a
/// [`ReportGate::Hosted`] pairing can admit the server while refusing every
/// client: `System` is chosen only by the server's own code path and is not
/// constructible from a wire frame, so an RPC can never present it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportAuthority {
    /// A seated player's `ReportMatchResult` RPC (the client path). Refused on a
    /// `Hosted` pairing.
    SeatedPlayer,
    /// The server's own hosted-game terminal handoff. Admitted on a `Hosted`
    /// pairing; the only writer of a hosted outcome.
    System,
}

/// Durable per-pairing hosting authority (see [`TournamentMeta::hosted`]).
///
/// Presence in the map marks a pairing as server-hosted (driving
/// [`ReportGate::Hosted`]) and is **durable provenance — never removed once
/// set**: a server-hosted pairing stays `Hosted` for the life of the tournament,
/// so a client can never overwrite the server's verified result even after the
/// game is torn down. The `generation` is a monotonic epoch bumped on every
/// (re)host, so a stale terminal from a superseded game can be fenced out by the
/// server before it publishes (the "current-game fence"); because the marker is
/// never reset, the generation cannot repeat. This core only *stores* the
/// generation; the atomic validate→publish and the receipt that carries it
/// across a restart are the server layer's responsibility (as is freeing the
/// live game) — the core never touches `GameState` or a `game_code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedMatch {
    /// Monotonic host epoch, incremented on each (re)host of this pairing.
    pub generation: u32,
}

/// A pairing the server layer may spawn a game for right now: hosted-eligible,
/// every seat's deck submitted, and no outcome yet. The core owns this
/// readiness judgement ([`TournamentManager::hostable_pairings`]) and hands the
/// server exactly the seats and decks it needs, so `game_code` and `GameState`
/// never cross into this core. The decks are cloned out (owned) so the server
/// can resolve and seat them without holding a borrow across a later
/// [`TournamentManager::begin_hosting`] `&mut` call.
#[derive(Debug, Clone, PartialEq)]
pub struct HostablePairing {
    pub pairing_id: PairingId,
    /// One entry per seat, in `TournamentPairing::players` order — so seat `i`
    /// is `pairing.players[i]`, the same ordering the game-over handoff maps a
    /// game `PlayerId` back through.
    pub seats: Vec<HostableSeat>,
}

/// One seat of a [`HostablePairing`]: the entrant's key, their display name, and
/// the deck they submitted for hosted play.
#[derive(Debug, Clone, PartialEq)]
pub struct HostableSeat {
    pub player_key: String,
    pub display_name: String,
    pub deck: DeckData,
}

/// Which bracket shape the same [`TournamentManager`] runs for a tournament.
/// `SingleElimination` covers MTR Appendix E's 4-8 player case — the whole
/// contiguous range, byes included, not only the power-of-two counts (see
/// [`SINGLE_ELIMINATION_MIN_PLAYERS`]/[`SINGLE_ELIMINATION_MAX_PLAYERS`]). It
/// is gated to `MatchArity::HEAD_TO_HEAD` at construction time, because
/// pod-based single elimination (advancement semantics for a multi-player
/// bracket match) is an unresolved design question explicitly excluded from
/// v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BracketShape {
    Swiss,
    SingleElimination,
}

// ---------------------------------------------------------------------------
// Pairings and outcomes
// ---------------------------------------------------------------------------

/// Stable, tournament-scoped pairing identity — a monotonic counter, not a
/// re-derivable index. Pairings are never removed or reordered, and this never
/// leaves the tournament's own scope, so a plain `u32` is sufficient: there is
/// no invalid state space for a validated newtype to reject.
pub type PairingId = u32;

/// The reported content of a *played* pairing. Per MSTR, match results (not
/// individual game results) are reported for pods: a pod match has exactly one
/// winner or is a full draw, never per-seat placement. Never represents a bye
/// or a forfeit — see [`PairingOutcome`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PodOutcome {
    /// `game_wins` is validated differently by arity (see
    /// [`validate_match_result`]): at `HEAD_TO_HEAD` it MUST contain exactly
    /// the two participants with a legal completed-Bo3 tally; for a pod
    /// (`arity > 2`) it MUST be empty, because pods are single-game per MSTR
    /// and there is no per-player game-win count to report.
    Decisive {
        winner: String,
        game_wins: HashMap<String, u8>,
    },
    Draw,
}

/// A pairing's resolved outcome. Three distinct variants rather than a
/// `bool is_bye` + `Option<String> forfeit_winner` + `Option<PodOutcome>`
/// triple: the type itself makes "a bye, a forfeit and a reported result are
/// mutually exclusive" a compile-time fact instead of a runtime invariant
/// three loose fields could violate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PairingOutcome {
    /// Auto-assigned the instant a one-player pairing is generated — never
    /// client-reported, never passes through [`validate_match_result`].
    Bye,
    /// Auto-assigned when every player but one in a pairing has dropped before
    /// the pairing was reported; the remaining player wins by forfeit. Also
    /// server-assigned only, and permanent once assigned.
    Forfeit { winner: String },
    /// A real, client-or-organizer-reported result for a pairing that was
    /// actually played.
    Reported(PodOutcome),
}

/// One generated pairing. `players` holds 2 keys for a head-to-head pairing,
/// up to `arity` for a pod, exactly `arity - 1` for a short pod, or exactly 1
/// for a bye.
///
/// `TournamentMeta::pairings` accumulates every pairing ever generated, across
/// every round — never pruned, never summarized into running totals elsewhere.
/// Match points, opponents faced, `had_bye` and `had_short_pod` are all
/// derived by scanning that list fresh, which is what makes replay-safe result
/// correction well-defined: [`TournamentManager::report_result`] is a single
/// `outcome` write, and every derived view recomputes from the corrected
/// history on its next read. There is no cache or running total a correction
/// could leave stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TournamentPairing {
    pub id: PairingId,
    pub round: u32,
    pub players: Vec<String>,
    /// `None` = pending; `Some(_)` once resolved.
    pub outcome: Option<PairingOutcome>,
}

impl TournamentPairing {
    /// The player credited with the win, if this pairing has one. `None` for a
    /// pending pairing and for a draw.
    pub fn winner(&self) -> Option<&str> {
        match &self.outcome {
            Some(PairingOutcome::Bye) => self.players.first().map(String::as_str),
            Some(PairingOutcome::Forfeit { winner }) => Some(winner.as_str()),
            Some(PairingOutcome::Reported(PodOutcome::Decisive { winner, .. })) => {
                Some(winner.as_str())
            }
            Some(PairingOutcome::Reported(PodOutcome::Draw)) | None => None,
        }
    }

    fn seats(&self, player_key: &str) -> bool {
        self.players.iter().any(|k| k == player_key)
    }
}

/// Has this player already received a bye? Derived fresh from the pairing
/// history on every call — deliberately NOT a stored, incrementally-mutated
/// field, so a corrected result or a re-generated round cannot leave it stale.
pub fn had_bye(player_key: &str, pairings: &[TournamentPairing]) -> bool {
    pairings.iter().any(|p| {
        p.players.len() == 1 && p.players[0] == player_key && p.outcome == Some(PairingOutcome::Bye)
    })
}

/// Has this player already been seated in a short (`arity - 1`) pod? MSTR:
/// "it is desirable that Players only get matched in smaller size pods at most
/// once per event."
///
/// Always `false` at `HEAD_TO_HEAD`, where `arity - 1 == 1` is the bye path,
/// not a short pod — [`had_bye`] is the fairness query there.
pub fn had_short_pod(player_key: &str, arity: MatchArity, pairings: &[TournamentPairing]) -> bool {
    let short = usize::from(arity.short_pod_size());
    if short < 2 {
        return false;
    }
    pairings
        .iter()
        .any(|p| p.players.len() == short && p.seats(player_key))
}

/// Every distinct player this player has already been seated with, across
/// every round. Derived fresh; used for rematch avoidance.
pub fn prior_opponents(player_key: &str, pairings: &[TournamentPairing]) -> HashSet<String> {
    let mut out = HashSet::new();
    for pairing in pairings.iter().filter(|p| p.seats(player_key)) {
        out.extend(
            pairing
                .players
                .iter()
                .filter(|k| k.as_str() != player_key)
                .cloned(),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// Players, meta, requests
// ---------------------------------------------------------------------------

/// A registered entrant. `had_bye`/`had_short_pod` are deliberately absent as
/// fields — they are derived queries over the pairing history (see
/// [`had_bye`]), so there is nothing to fall out of sync with a correction.
///
/// `PartialEq` but not `Eq`: the submitted [`DeckData`] carries a
/// `CommanderBracketTier`/`Vec<String>` payload that is only `PartialEq`, and
/// nothing uses a `TournamentPlayer` as a hash-set/map key, so the stronger
/// bound is neither available nor needed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TournamentPlayer {
    pub player_key: String,
    /// Minted at join via [`TournamentCredential::mint`], NOT socket-bound:
    /// closing and reopening a socket must not drop a player's standing. It
    /// does expire ([`TOURNAMENT_CREDENTIAL_TTL_MS`]) and can be rotated
    /// ([`TournamentManager::renew_credential`]), which is what bounds a
    /// leaked bearer token in time without re-binding authority to a socket.
    pub player_token: TournamentCredential,
    pub display_name: String,
    pub dropped: bool,
    /// The deck this entrant submitted for **server-hosted** play, or `None`
    /// until they submit one (see [`TournamentManager::submit_deck`]). Held as
    /// the raw client-submitted [`DeckData`] — the same shape a casual
    /// `CreateGameWithSettings` carries — and resolved into a game deck only when
    /// the server spawns the pairing's table (a later PR). The tournament itself
    /// enforces no deck legality and never touches `GameState`; this is just the
    /// deck to hand the hosted game.
    ///
    /// **Private, never projected.** A decklist must not leak to opponents before
    /// the match, so this field is NOT carried on the wire `PlayerSummary` — only
    /// a derived `deck_submitted: bool` is (readiness display). `#[serde(default)]`
    /// so an entrant persisted before hosting existed deserializes cleanly, and
    /// `skip_serializing_if` so re-serializing such an entrant writes exactly the
    /// bytes the released writer stored (no added `"deck":null`): a restored
    /// snapshot must never be larger than the one that was stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deck: Option<DeckData>,
}

/// The match structure an event runs at a given arity when the organizer names
/// none. Head-to-head defaults to best-of-three (MTR §2.1); pods default to
/// best-of-one, because MSTR pods are single-game — and [`MatchType::Bo3`] is
/// inherently 2-player besides. An organizer may override head-to-head to
/// [`MatchType::Bo1`] (e.g. a single-game single-elimination event), but a `Bo3`
/// override at any other arity is rejected at create time.
pub fn default_match_type(arity: MatchArity) -> MatchType {
    if arity == MatchArity::HEAD_TO_HEAD {
        MatchType::Bo3
    } else {
        MatchType::Bo1
    }
}

/// Fields a caller supplies when creating a tournament. A request struct
/// rather than a long positional argument list, matching
/// [`crate::lobby::RegisterGameRequest`]'s precedent in this crate.
#[derive(Debug, Clone)]
pub struct CreateTournamentRequest {
    pub name: String,
    pub arity: MatchArity,
    pub scoring: ScoringPolicy,
    pub bracket: BracketShape,
    /// Organizer override. `None` uses the bracket- and arity-selected
    /// default ([`default_total_rounds`]), resolved against the live player
    /// count rather than frozen at creation time (when nobody has joined
    /// yet) — and then latched into
    /// [`TournamentMeta::resolved_total_rounds`] once round 1 is paired, so
    /// a drop cannot shorten a schedule that is already being played.
    pub total_rounds: Option<u32>,
    /// "Automatic + N": add N to the bracket- and arity-derived default round
    /// count. Mutually exclusive with `total_rounds` (an EXACT override);
    /// supplying both is rejected before this request is built. `None` adds
    /// nothing. The base default stays server-owned — see
    /// [`TournamentMeta::total_rounds`].
    pub plus_rounds: Option<u32>,
    /// The event's game-format label (display metadata only — the tournament
    /// enforces no deck legality and never touches `GameState`). `None` names
    /// no format.
    pub format: Option<GameFormat>,
    /// The match structure (Bo1 / Bo3). `None` resolves to
    /// [`default_match_type`] for the arity. An explicit `Bo3` at an arity other
    /// than head-to-head is rejected before this request is built.
    pub match_type: Option<MatchType>,
}

/// One tournament's durable record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TournamentMeta {
    pub code: String,
    pub name: String,
    /// Minted at creation via [`TournamentCredential::mint`], NOT
    /// socket-bound. Expires and rotates on the same terms as
    /// [`TournamentPlayer::player_token`].
    pub organizer_token: TournamentCredential,
    pub arity: MatchArity,
    pub scoring: ScoringPolicy,
    pub bracket: BracketShape,
    /// `None` means "use [`default_total_rounds`]". Stored as an `Option`
    /// rather than an eagerly-resolved `u32` because at creation time the
    /// player count is zero, and the default is keyed on
    /// `(bracket, arity, player_count)` — resolving it against an empty field
    /// would bake in a meaningless value. The default is instead latched into
    /// [`Self::resolved_total_rounds`] at the first moment it *is* meaningful,
    /// when round 1 is paired. Read through [`TournamentMeta::total_rounds`].
    pub total_rounds_override: Option<u32>,
    /// The *engine-computed* round count, latched the first time round 1 is
    /// paired — as opposed to [`Self::total_rounds_override`], which is the
    /// *organizer's* explicit choice and always wins over this one. `None`
    /// until round 1 exists, so a `Registration` event whose field is still
    /// growing keeps resolving [`Self::total_rounds`] live.
    ///
    /// Latched rather than recomputed because [`default_total_rounds`] is
    /// keyed on the *active* player count, and a drop shrinks that count
    /// mid-event: a 3-player single-elimination bracket is two rounds deep,
    /// but one round-1 drop would recompute the default to 1 and the round
    /// ceiling in [`TournamentManager::generate_pairings`] would then refuse
    /// the bracket's own final. The schedule an event started under is the
    /// schedule it finishes under.
    ///
    /// The latched value ALREADY folds in [`Self::plus_rounds`]: it is
    /// [`Self::total_rounds`]'s live result at round 1, and that resolver adds
    /// the "+N" to the base default. So the "+N" survives a mid-event drop for
    /// the same reason the base does, with no special handling here.
    pub resolved_total_rounds: Option<u32>,
    /// "Automatic + N": how many rounds to add on top of the bracket- and
    /// arity-derived default. `None`/`Some(0)` add nothing. Ignored entirely
    /// when [`Self::total_rounds_override`] is set — an exact count wins outright
    /// (and the two are mutually exclusive at create-validation). Read through
    /// [`Self::total_rounds`].
    pub plus_rounds: Option<u32>,
    /// The event's game-format label (Standard, Commander, …), or `None`.
    /// Display metadata only: the tournament enforces no deck legality and
    /// never touches `GameState`. Surfaced on [`crate::protocol::TournamentSummary::format`].
    pub format: Option<GameFormat>,
    /// The RESOLVED match structure (Bo1 / Bo3) — the organizer's choice or the
    /// arity default ([`default_match_type`]), fixed at creation. Governs the
    /// reported outcome shape in [`validate_match_result`] (Bo1 ⇒ single winner,
    /// empty `game_wins`; Bo3 ⇒ the completed 2-of-3 tally). Bo3 only ever holds
    /// at head-to-head. Surfaced on [`crate::protocol::TournamentSummary::match_type`].
    pub match_type: MatchType,
    pub current_round: u32,
    pub status: TournamentStatus,
    pub players: Vec<TournamentPlayer>,
    /// Durable pairing history — the single source of truth every derived
    /// view reads fresh.
    pub pairings: Vec<TournamentPairing>,
    /// Server-hosted pairings, keyed by [`PairingId`]. Presence marks a pairing
    /// as being played on a server-authoritative table ([`ReportGate::Hosted`]);
    /// the [`HostedMatch`] carries the current host generation. Empty for a
    /// manual (self-reported) tournament, and for every pairing not currently
    /// hosted. A [`BTreeMap`] for deterministic serialization. `#[serde(default)]`
    /// so a tournament persisted before hosting existed deserializes cleanly.
    #[serde(default)]
    pub hosted: BTreeMap<PairingId, HostedMatch>,
    /// Unix seconds, matching [`crate::lobby::LobbyManager`]'s own convention.
    pub created_at: u64,
    /// Bumped on every mutation *and* on every status transition, so it
    /// doubles as "time of the most recent state change" for retention
    /// purposes without a second timestamp field.
    pub last_activity_at: u64,
}

impl TournamentMeta {
    /// The scheduled round count, resolved in three tiers:
    ///
    /// 1. [`Self::total_rounds_override`] — the organizer's explicit choice,
    ///    which always wins outright.
    /// 2. [`Self::resolved_total_rounds`] — the computed default, latched
    ///    when round 1 was paired. Recomputation stops there on purpose: the
    ///    default is keyed on the active player count, and a mid-event drop
    ///    must not shorten a schedule that is already being played (see that
    ///    field for the single-elimination case it would otherwise break).
    /// 3. Otherwise the live bracket- and arity-selected default for the
    ///    current active-player count, plus [`Self::plus_rounds`] — the right
    ///    answer for an event that has not started yet, whose field is still
    ///    growing.
    ///
    /// The `plus_rounds` "+N" applies only to tier 3. An exact override (tier 1)
    /// already names the total, and the tier-2 latch captured tier 3's result
    /// (base + N) at round 1, so the "+N" is folded in there too.
    ///
    /// All three inputs to the base of that last tier go through the single
    /// [`default_total_rounds`] authority rather than being branched on here,
    /// so a caller holding a bare `(bracket, arity, player_count)` gets the
    /// same base this does.
    pub fn total_rounds(&self) -> u32 {
        self.total_rounds_override
            .or(self.resolved_total_rounds)
            .unwrap_or_else(|| {
                default_total_rounds(self.bracket, self.arity, self.active_player_count())
                    .saturating_add(self.plus_rounds.unwrap_or(0))
            })
    }

    /// Non-dropped entrants, in join order.
    pub fn active_players(&self) -> impl Iterator<Item = &TournamentPlayer> {
        self.players.iter().filter(|p| !p.dropped)
    }

    pub fn active_player_count(&self) -> u32 {
        self.active_players().count() as u32
    }

    pub fn player(&self, player_key: &str) -> Option<&TournamentPlayer> {
        self.players.iter().find(|p| p.player_key == player_key)
    }

    /// The bytes this event's retained decks add to its persisted record: the sum
    /// of each submitted deck's [`retained_deck_charge`]. Exactly what a submission or
    /// withdrawal changes in the record's encoded size, so the rest of the record
    /// (the event's metadata) is independent of deck traffic. The deck account of
    /// the persistence boundary's reservation
    /// ([`crate::broker::EVENT_DECK_RESERVE_ENCODED_BYTES`]).
    pub fn retained_deck_bytes(&self) -> usize {
        self.players
            .iter()
            .filter_map(|p| p.deck.as_ref())
            .map(retained_deck_charge)
            .fold(0usize, usize::saturating_add)
    }

    pub fn pairing(&self, id: PairingId) -> Option<&TournamentPairing> {
        self.pairings.iter().find(|p| p.id == id)
    }

    /// The first pairing in this tournament's history that still has no
    /// outcome, if any — the single authority both round advancement
    /// ([`TournamentManager::generate_pairings`]) and completion
    /// ([`TournamentManager::complete_tournament`]) consult before moving the
    /// tournament forward, rather than each re-implementing the scan.
    ///
    /// Both refuse to move past an unresolved pairing. Leaving one behind is
    /// not recoverable: the missing match points silently distort every
    /// standing derived after it, a later round would seed itself from those
    /// distorted standings, and once the tournament reaches a terminal status
    /// [`TournamentManager::report_result`] refuses the write that would have
    /// fixed it. An organizer whose players never reported has
    /// [`TournamentManager::drop_player`] (auto-forfeit) or an explicit report
    /// as the way out — both leave a stated reason in the history, which
    /// silently pairing around the hole would not.
    ///
    /// Scans every round, not just [`Self::current_round`]. The
    /// `generate_pairings` guard means no earlier round can hold a pending
    /// pairing, so this is the invariant being *checked* rather than assumed —
    /// and it costs one pass over a list that is already scanned fresh for
    /// every derived view.
    pub fn first_unresolved_pairing(&self) -> Option<&TournamentPairing> {
        self.pairings.iter().find(|p| p.outcome.is_none())
    }

    /// Which ranked tiebreak list applies, selected by arity.
    pub fn tiebreak_order(&self) -> TiebreakOrder {
        TiebreakOrder::for_arity(self.arity)
    }

    /// Which tournament-scoped gated actions this manager would currently
    /// admit from a correctly credentialed actor, independent of who is
    /// asking.
    ///
    /// **The single authority.** [`TournamentManager::generate_pairings`],
    /// [`TournamentManager::complete_tournament`] and
    /// [`TournamentManager::drop_player`] each consult this rather than
    /// re-testing the status themselves, so the value a client is shown and
    /// the refusal a handler produces cannot disagree. Without that, publishing
    /// this on the wire would install a *second* server-side authority beside
    /// the handlers — strictly worse than the client-side duplication it
    /// replaces.
    ///
    /// Scoped to the conjuncts that are viewer-independent AND
    /// pairing-independent. The round ceiling and the unresolved-pairing guard
    /// are deliberately absent: both are transient, both are re-checked by
    /// `generate_pairings` itself, and folding them in would make this answer
    /// "no" for a round the organizer can make available simply by collecting
    /// the outstanding result.
    ///
    /// `EndTournament` is withheld during [`TournamentStatus::Registration`].
    /// Completing an event that has never paired a round would mint a
    /// permanently-retained `Completed` record with no pairings, which
    /// [`TournamentStatus::Completed`]'s own contract — "every pairing that
    /// exists has a resolved outcome", a trustworthy final *result* — does not
    /// describe. Abandoning a registration is already a lifecycle rule
    /// ([`REGISTRATION_TIMEOUT_SECS`]), not an organizer action.
    pub fn open_actions(&self) -> BTreeSet<TournamentAction> {
        let mut open = BTreeSet::new();
        if self.status.is_terminal() {
            return open;
        }
        open.insert(TournamentAction::StartRound);
        open.insert(TournamentAction::Drop);
        if self.status != TournamentStatus::Registration {
            open.insert(TournamentAction::EndTournament);
        }
        open
    }

    /// The pairing-scoped counterpart of [`Self::open_actions`]: why a report
    /// for `pairing` would be refused, or [`ReportGate::Open`] if it would not
    /// be.
    ///
    /// **The single authority**, consulted by
    /// [`TournamentManager::report_result`] rather than duplicated there.
    ///
    /// A pairing that already carries a [`PairingOutcome::Reported`] is
    /// **`Open`**, not refused: `report_result` is a single `outcome` write and
    /// every derived view recomputes from the corrected history, so
    /// re-reporting is how a correction is made.
    /// Is this pairing eligible to be served on a server-authoritative hosted
    /// table? The hosted vertical is scoped to **Swiss + head-to-head + Bo3** —
    /// the one configuration whose every terminal is representable and covered by
    /// an existing trusted primitive (a Bo3 match forfeit for a disconnect; a
    /// legal [`PodOutcome::Draw`] for a drawn game). Single-elimination, pods, and
    /// Bo1 head-to-head are excluded (later chains). A bye (one seat) is never
    /// hostable. Whether both seats are *ready* (decks submitted) is a separate
    /// server-layer gate, not checked here.
    pub fn is_hosted_eligible(&self, pairing: &TournamentPairing) -> bool {
        self.bracket == BracketShape::Swiss
            && self.arity == MatchArity::HEAD_TO_HEAD
            && self.match_type == MatchType::Bo3
            && pairing.players.len() == 2
    }

    /// Whether every seat in `pairing` has submitted a deck
    /// ([`TournamentManager::submit_deck`]) — the readiness gate the server
    /// checks before it can host the pairing's game, since a player without a
    /// deck cannot be seated at a server-authoritative table. Orthogonal to
    /// [`Self::is_hosted_eligible`] (the bracket/arity/match-type shape check): a
    /// pairing must pass BOTH to be hosted.
    pub fn pairing_decks_submitted(&self, pairing: &TournamentPairing) -> bool {
        pairing.players.iter().all(|key| {
            self.players
                .iter()
                .any(|p| &p.player_key == key && p.deck.is_some())
        })
    }

    /// Single authority for reclaiming retained decks when a tournament becomes
    /// terminal (`Completed`/`Abandoned`). Submitted decks are pure server-hosting
    /// registration — once no pairing can ever be hosted again (hosting and deck
    /// resubmission both refuse on a terminal status), the decks are dead weight.
    /// Dropping them reclaims their bytes from the single-key broker snapshot so a
    /// terminal event stops charging its [`MAX_EVENT_DECK_ENCODED_BYTES`] budget and
    /// the complete-snapshot bound ([`crate::broker::MAX_SNAPSHOT_ENCODED_BYTES`]),
    /// keeping the persisted deck cost bounded by the *live* events alone. The derived `deck_submitted`
    /// readiness flag on a terminal event's `PlayerSummary` consequently reads
    /// false, which is correct: readiness is moot once nothing can be hosted. Pure
    /// bookkeeping — pairing results, standings, and drop history are untouched.
    fn release_retained_decks(&mut self) {
        for player in &mut self.players {
            player.deck = None;
        }
    }

    /// Whether `pairing` is still being played on a server-hosted table: the
    /// event is running, the pairing is hosted, and it has no outcome yet. This
    /// is the single authority for which hosted pairings the server layer may
    /// advertise a live game for or deliver a seat in. A pairing settled by a
    /// drop's forfeit, by a server report, or frozen by a terminal event is not
    /// live, whatever game the server layer still holds for it.
    pub fn is_live_hosted(&self, pairing: &TournamentPairing) -> bool {
        !self.status.is_terminal()
            && pairing.outcome.is_none()
            && self.hosted.contains_key(&pairing.id)
    }

    /// The live hosted pairing ([`Self::is_live_hosted`]) that seats
    /// `player_key`, if any. At most one exists: round advancement refuses to
    /// pass an unresolved pairing ([`Self::first_unresolved_pairing`]), and a
    /// round seats each entrant once.
    pub fn live_hosted_pairing(&self, player_key: &str) -> Option<&TournamentPairing> {
        self.pairings
            .iter()
            .find(|pairing| pairing.seats(player_key) && self.is_live_hosted(pairing))
    }

    pub fn report_gate(&self, pairing: &TournamentPairing) -> ReportGate {
        if self.status.is_terminal() {
            return ReportGate::TournamentNotRunning;
        }
        match pairing.outcome {
            Some(PairingOutcome::Bye) => ReportGate::Bye,
            Some(PairingOutcome::Forfeit { .. }) => ReportGate::Forfeit,
            // A hosted pairing (pending or already server-reported) stays
            // `Hosted`, so a client report is refused and a re-report is only
            // ever the server's own correction. Bye/Forfeit still win — the
            // hosting layer never spawns a game for a pre-resolved pairing, but
            // were one somehow marked hosted, it remains unreportable.
            Some(PairingOutcome::Reported(_)) | None => {
                if self.hosted.contains_key(&pairing.id) {
                    ReportGate::Hosted
                } else {
                    ReportGate::Open
                }
            }
        }
    }
}

/// Recommended round count when the organizer supplies no override.
///
/// **`BracketShape::SingleElimination` — not a table lookup at all.** A
/// single-elimination bracket's length is a property of its own shape, not a
/// recommendation: [`build_single_elimination_round`] rounds the field up to
/// `next_power_of_two()` slots and halves the survivors every round, so a
/// `2^r`-slot bracket is decided in exactly `r` rounds (2 players -> 1,
/// 3-4 -> 2, 5-8 -> 3), and the pairing builder itself refuses a further
/// round once one entrant is left. Consulting the Swiss tables here would
/// report a round the bracket can never pair. A field below
/// [`SINGLE_ELIMINATION_MIN_PLAYERS`] yields 0 — the same "there is no
/// bracket to run" the pairing builder rejects, rather than a fabricated
/// floor.
///
/// **`BracketShape::Swiss`** uses two separate cited tables, selected by
/// arity — MTR Appendix E and MSTR's own table are genuinely different inputs
/// to the same kind of lookup, not one table with an extra column.
///
/// **`HEAD_TO_HEAD` — MTR Appendix E, i.e. the doubling rule.** Its rows are
/// exactly "the smallest `r` with `2^r >= players`", floored at 3 for the 4-8
/// bracket: 4-8 -> 3, 9-16 -> 4, 17-32 -> 5, 33-64 -> 6, 65-128 -> 7, and the
/// same doubling continues unbroken above that — 129-256 -> 8, 257-512 -> 9,
/// 513-1024 -> 10, 1025-2048 -> 11, and so on. There is no plateau and no
/// off-power-of-two row boundary anywhere in the sequence, so nothing here
/// caps or special-cases large fields. The boundaries were confirmed against
/// direct real-world tournament-organizer experience (16 -> 4 and 17 -> 5
/// exactly, with the pattern holding cleanly upward);
/// `default_total_rounds_follows_the_doubling_rule_without_plateau` pins every
/// one of them, including 1025 -> 11 as proof the count keeps climbing.
///
/// This is literally the same arithmetic as the `SingleElimination` arm above:
/// both are `ceil(log2(field))`, because the number of Swiss rounds needed to
/// separate a field is the depth of the bracket that would decide it. The only
/// difference is Swiss's 3-round floor. An organizer who wants a different
/// value — matching some other published chart for an unusual format, or
/// running a very large field to a different length — sets
/// [`TournamentMeta::total_rounds_override`], which wins outright.
///
/// **`arity > HEAD_TO_HEAD` — MSTR's own table** for 4-player pods, quoted in
/// `RESEARCH.md` §13: 6-16 -> 2 rounds, 17-24 -> 3, 25-32 -> 4, 33-40 -> 5,
/// 41-64 -> 5, plus a stated Competitive-REL minimum of 2 rounds for
/// multiplayer events. The table's own 4-5 player row is "single elimination
/// only, no Swiss", which v1 cannot honour (pod single elimination is excluded
/// from v1), so those counts fall back to that 2-round minimum. The table
/// stops at 64 players and is stated for 4-player pods specifically; larger
/// fields and other pod sizes clamp to its last published row rather than
/// extrapolating a row the source never published.
pub fn default_total_rounds(bracket: BracketShape, arity: MatchArity, player_count: u32) -> u32 {
    match bracket {
        // Bracket depth: ceil(log2(slots)) for the same `next_power_of_two()`
        // slot count `build_single_elimination_round` seeds round 1 from.
        // Computed in `u64` so the widening is total for every `u32` field.
        BracketShape::SingleElimination => {
            u64::from(player_count).next_power_of_two().trailing_zeros()
        }
        BracketShape::Swiss => {
            if arity == MatchArity::HEAD_TO_HEAD {
                // Smallest r with 2^r >= max(player_count, 8): the `max` is
                // Appendix E's floor of 3 rounds for the 4-8 bracket.
                let target = u64::from(player_count.max(8));
                let mut rounds = 0u32;
                while (1u64 << rounds) < target {
                    rounds += 1;
                }
                rounds
            } else {
                match player_count {
                    0..=16 => 2,
                    17..=24 => 3,
                    25..=32 => 4,
                    _ => 5,
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Standings and tiebreaks
// ---------------------------------------------------------------------------

/// Which ranked tiebreak list applies. MTR and MSTR use genuinely different
/// tiebreak *axes*, not just different constants plugged into the same axes
/// (MSTR has no per-player game-win axis at all, since pods are single-game;
/// it adds an opponents'-average-match-points axis 1v1 does not have), so this
/// is a selected order rather than one parameterized list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TiebreakOrder {
    /// MTR §3.1: match points, opponents' match-win %, game-win %, opponents'
    /// game-win %.
    HeadToHead,
    /// MSTR: match points, match-win % (bye-adjusted), opponents' average
    /// match points, opponents' match-win %.
    Multiplayer,
}

impl TiebreakOrder {
    pub fn for_arity(arity: MatchArity) -> Self {
        if arity == MatchArity::HEAD_TO_HEAD {
            Self::HeadToHead
        } else {
            Self::Multiplayer
        }
    }
}

/// The computed tiebreak axes for one player, in the order they rank. Modelled
/// as an enum rather than a positional `Vec<f64>` so each axis keeps its name
/// and the variant matches the [`TiebreakOrder`] that produced it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Tiebreaks {
    HeadToHead {
        opponents_match_win_pct: f64,
        game_win_pct: f64,
        opponents_game_win_pct: f64,
    },
    Multiplayer {
        match_win_pct: f64,
        opponents_avg_match_points: f64,
        opponents_match_win_pct: f64,
    },
}

impl Tiebreaks {
    /// Ranked comparison keys, most significant first.
    pub fn keys(&self) -> [f64; 3] {
        match *self {
            Tiebreaks::HeadToHead {
                opponents_match_win_pct,
                game_win_pct,
                opponents_game_win_pct,
            } => [
                opponents_match_win_pct,
                game_win_pct,
                opponents_game_win_pct,
            ],
            Tiebreaks::Multiplayer {
                match_win_pct,
                opponents_avg_match_points,
                opponents_match_win_pct,
            } => [
                match_win_pct,
                opponents_avg_match_points,
                opponents_match_win_pct,
            ],
        }
    }
}

/// One row of the computed standings. Every field is derived fresh from the
/// pairing history; nothing here is stored on the tournament.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TournamentStanding {
    pub player_key: String,
    pub display_name: String,
    pub dropped: bool,
    pub match_points: u32,
    /// Resolved pairings with real opponents. Byes are excluded (they are
    /// counted separately) so the MSTR match-win-percentage formula's
    /// denominator is right.
    pub matches_played: u32,
    pub byes: u32,
    pub tiebreaks: Tiebreaks,
}

/// Raw per-player totals scanned out of the pairing history.
#[derive(Debug, Clone, Default)]
struct PlayerRecord {
    match_points: u32,
    matches_played: u32,
    byes: u32,
    game_wins: u32,
    games_played: u32,
    /// One entry per co-seated opponent per resolved pairing — a multiset, so
    /// opponent averages are per-match the way MTR computes them. Byes
    /// contribute nothing (there was no real opponent that round).
    opponents: Vec<String>,
}

fn player_records(meta: &TournamentMeta) -> HashMap<String, PlayerRecord> {
    let scoring = meta.scoring;
    let mut records: HashMap<String, PlayerRecord> = meta
        .players
        .iter()
        .map(|p| (p.player_key.clone(), PlayerRecord::default()))
        .collect();

    for pairing in &meta.pairings {
        let Some(outcome) = &pairing.outcome else {
            continue;
        };
        for key in &pairing.players {
            let Some(record) = records.get_mut(key.as_str()) else {
                continue;
            };
            match outcome {
                PairingOutcome::Bye => {
                    record.match_points += u32::from(scoring.win_points());
                    record.byes += 1;
                    // MTR Appendix C: a bye is recorded as a 2-0 win for the
                    // player's own game-win percentage.
                    record.game_wins += 2;
                    record.games_played += 2;
                }
                PairingOutcome::Forfeit { winner } => {
                    record.matches_played += 1;
                    record.match_points += u32::from(if winner == key {
                        scoring.win_points()
                    } else {
                        scoring.loss_points()
                    });
                }
                PairingOutcome::Reported(PodOutcome::Draw) => {
                    record.matches_played += 1;
                    record.match_points += u32::from(scoring.draw_points());
                }
                PairingOutcome::Reported(PodOutcome::Decisive { winner, game_wins }) => {
                    record.matches_played += 1;
                    record.match_points += u32::from(if winner == key {
                        scoring.win_points()
                    } else {
                        scoring.loss_points()
                    });
                    if game_wins.is_empty() {
                        // MTR §3.1: a single-game result (a Bo1 event or a pod —
                        // both validated to carry an empty `game_wins`) is still
                        // one played game. Record it as 1-0 for the winner and
                        // 0-1 for every other seated player, so the winner earns
                        // a real game-win percentage instead of collapsing to the
                        // `1 / win_points` floor the way an unplayed record does.
                        record.games_played += 1;
                        if winner == key {
                            record.game_wins += 1;
                        }
                    } else {
                        record.game_wins += u32::from(game_wins.get(key).copied().unwrap_or(0));
                        record.games_played +=
                            game_wins.values().map(|w| u32::from(*w)).sum::<u32>();
                    }
                }
            }
            if pairing.players.len() > 1 {
                record.opponents.extend(
                    pairing
                        .players
                        .iter()
                        .filter(|other| other.as_str() != key.as_str())
                        .cloned(),
                );
            }
        }
    }
    records
}

/// MSTR: `(match points - byes * points-per-win) / (matches played *
/// points-per-win)`, floored at `1 / points-per-win`. A player with no
/// non-bye matches yet sits exactly on the floor rather than producing a
/// division by zero.
fn match_win_pct(record: &PlayerRecord, scoring: &ScoringPolicy) -> f64 {
    let floor = scoring.tiebreak_floor();
    if record.matches_played == 0 {
        return floor;
    }
    let per_win = f64::from(scoring.win_points());
    let earned = f64::from(record.match_points) - f64::from(record.byes) * per_win;
    let possible = f64::from(record.matches_played) * per_win;
    (earned / possible).max(floor)
}

/// MTR §3.1 game-win percentage, sharing the same `1 / win_points` floor.
fn game_win_pct(record: &PlayerRecord, scoring: &ScoringPolicy) -> f64 {
    let floor = scoring.tiebreak_floor();
    if record.games_played == 0 {
        return floor;
    }
    (f64::from(record.game_wins) / f64::from(record.games_played)).max(floor)
}

/// Average of `value` over this player's opponents, `empty` when they have
/// none yet.
fn opponents_average(
    record: &PlayerRecord,
    records: &HashMap<String, PlayerRecord>,
    empty: f64,
    value: impl Fn(&PlayerRecord) -> f64,
) -> f64 {
    let mut total = 0.0;
    let mut count = 0u32;
    for opponent in record.opponents.iter().filter_map(|key| records.get(key)) {
        total += value(opponent);
        count += 1;
    }
    if count == 0 {
        empty
    } else {
        total / f64::from(count)
    }
}

fn compare_keys(left: &[f64; 3], right: &[f64; 3]) -> Ordering {
    left.iter()
        .zip(right.iter())
        .map(|(a, b)| a.partial_cmp(b).unwrap_or(Ordering::Equal))
        .find(|ordering| *ordering != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

impl TournamentMeta {
    /// Full standings, best first. Sorted by match points, then by the
    /// arity-selected tiebreak axes in order, then by `player_key` so the
    /// result is deterministic (this core injects no randomness).
    pub fn standings(&self) -> Vec<TournamentStanding> {
        let records = player_records(self);
        let order = self.tiebreak_order();
        let scoring = self.scoring;
        let floor = scoring.tiebreak_floor();

        let mut rows: Vec<TournamentStanding> = self
            .players
            .iter()
            .map(|player| {
                let record = &records[&player.player_key];
                let tiebreaks = match order {
                    TiebreakOrder::HeadToHead => Tiebreaks::HeadToHead {
                        opponents_match_win_pct: opponents_average(record, &records, floor, |r| {
                            match_win_pct(r, &scoring)
                        }),
                        game_win_pct: game_win_pct(record, &scoring),
                        opponents_game_win_pct: opponents_average(record, &records, floor, |r| {
                            game_win_pct(r, &scoring)
                        }),
                    },
                    TiebreakOrder::Multiplayer => Tiebreaks::Multiplayer {
                        match_win_pct: match_win_pct(record, &scoring),
                        opponents_avg_match_points: opponents_average(record, &records, 0.0, |r| {
                            f64::from(r.match_points)
                        }),
                        opponents_match_win_pct: opponents_average(record, &records, floor, |r| {
                            match_win_pct(r, &scoring)
                        }),
                    },
                };
                TournamentStanding {
                    player_key: player.player_key.clone(),
                    display_name: player.display_name.clone(),
                    dropped: player.dropped,
                    match_points: record.match_points,
                    matches_played: record.matches_played,
                    byes: record.byes,
                    tiebreaks,
                }
            })
            .collect();

        rows.sort_by(|a, b| {
            b.match_points
                .cmp(&a.match_points)
                .then_with(|| compare_keys(&b.tiebreaks.keys(), &a.tiebreaks.keys()))
                .then_with(|| a.player_key.cmp(&b.player_key))
        });
        rows
    }
}

// ---------------------------------------------------------------------------
// Match result validation
// ---------------------------------------------------------------------------

/// Validates a client-or-organizer-reported result against the pairing it
/// targets. [`PairingOutcome::Bye`] and [`PairingOutcome::Forfeit`] are
/// server-assigned and never reach this function: the reporting path only ever
/// carries a [`PodOutcome`].
///
/// This owns the outcome-SHAPE rules (winner membership, dropped-player guard,
/// and the per-`MatchType` game-win tally). The orthogonal bracket-advancement
/// rule — a single-elimination pairing may not be reported as a draw, because
/// [`TournamentPairing::winner`] is `None` for a draw and the bracket could not
/// advance — is enforced by the caller [`TournamentManager::report_result`],
/// which is the layer that knows the event's [`BracketShape`].
pub fn validate_match_result(
    pairing: &TournamentPairing,
    result: &PodOutcome,
    players: &[TournamentPlayer],
    match_type: MatchType,
) -> Result<(), String> {
    match result {
        // MSTR: all seated players draw together.
        PodOutcome::Draw => Ok(()),
        PodOutcome::Decisive { winner, game_wins } => {
            if !pairing.players.contains(winner) {
                return Err("Winner must be one of the pod's players".to_string());
            }
            // A dropped player can never be credited a win reported after
            // their drop. `pairing.players` keeps its original seat list (a
            // drop does not retroactively rewrite history), so membership
            // alone does not close this gap.
            if players.iter().any(|p| p.player_key == *winner && p.dropped) {
                return Err(format!(
                    "Winner {winner} has dropped and cannot be credited a win"
                ));
            }
            // The expected outcome shape is keyed on the event's match type, not
            // on arity: a `Bo1` head-to-head event reports a single game exactly
            // like a pod does, and `Bo3` only ever holds at head-to-head (pods
            // are single-game per MSTR; `Bo3` is inherently 2-player, and an
            // explicit `Bo3` at a larger arity is rejected at create time).
            match match_type {
                MatchType::Bo3 => {
                    // Require exactly the two participant keys with a legal
                    // completed-Bo3 tally. Bo3 implies head-to-head; a non-pair
                    // pairing here is a caller error, not a silently-skipped check.
                    if pairing.players.len() != 2 {
                        return Err(
                            "Best-of-three is head-to-head only; a pod match is single-game"
                                .to_string(),
                        );
                    }
                    let (a, b) = (&pairing.players[0], &pairing.players[1]);
                    if game_wins.len() != 2
                        || !game_wins.contains_key(a)
                        || !game_wins.contains_key(b)
                    {
                        return Err(
                            "Head-to-head Bo3 result must report game wins for exactly both players"
                                .to_string(),
                        );
                    }
                    let (wa, wb) = (game_wins[a], game_wins[b]);
                    // Legal completed best-of-three tallies only: someone reaches
                    // 2, the other has 0 or 1. Rejects 0-0/1-0 (unfinished), 2-2,
                    // 3-anything.
                    if !matches!((wa, wb), (2, 0) | (2, 1) | (0, 2) | (1, 2)) {
                        return Err(format!("Illegal Bo3 game-win tally {wa}-{wb}"));
                    }
                    let expected = if wa > wb { a } else { b };
                    if winner != expected {
                        return Err("Winner must match the player with more game wins".to_string());
                    }
                }
                MatchType::Bo1 => {
                    // A single game — every pod, and a head-to-head Bo1 event.
                    // One winner, no per-game tally to report.
                    if !game_wins.is_empty() {
                        return Err(
                            "Single-game result (Bo1 / pod) carries no game_wins - it must be empty"
                                .to_string(),
                        );
                    }
                }
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Round construction
// ---------------------------------------------------------------------------

/// How one round's active players split into pods, short pods and byes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundPartition {
    /// Pods seating a full `arity` players.
    pub full_pods: usize,
    /// Pods seating `arity - 1` players. Always 0 at `HEAD_TO_HEAD`, where an
    /// `arity - 1` pod is a bye.
    pub short_pods: usize,
    /// One-player pairings, resolved as [`PairingOutcome::Bye`] immediately.
    pub byes: usize,
}

/// Splits `n` active players into pods for one round.
///
/// The general partition: find the smallest `b` such that
/// `n - b * (arity - 1)` is a non-negative multiple of `arity`; `b` is the
/// number of short pods and the quotient is the number of full pods.
/// Minimising `b` first is what makes 9 players at arity 4 resolve to `3+3+3`
/// (`b = 3`, since `b = 0,1,2` all fail divisibility) and 10 resolve to
/// `4+3+3` (`b = 2`) rather than an arbitrarily larger number of short pods.
///
/// `arity` and `arity - 1` are consecutive integers and therefore coprime, so
/// a solution exists for every sufficiently large `n`; the small counts with
/// no all-`{arity-1, arity}` partition (at arity 4: `n` in `{1, 2, 5}`) are
/// resolved by the *outer* search, which hands the minimum number of players a
/// bye and re-runs the partition on the rest. That reproduces the design's
/// explicit degenerate table without hardcoding it: `n = 1` -> one bye,
/// `n = 2` -> two byes (the one accepted multiple-bye exception, since no pod
/// can form), `n = 5` -> one full pod plus one bye.
///
/// At `HEAD_TO_HEAD` the same search degenerates correctly on its own: short
/// pods are one-player pods, i.e. byes, so they are reported as `byes` here.
pub fn partition_round(n: usize, arity: MatchArity) -> RoundPartition {
    let seats = usize::from(arity.get());
    let short_size = usize::from(arity.short_pod_size());

    for byes in 0..=n {
        let seated = n - byes;
        for short_pods in 0..seats {
            let Some(remainder) = seated.checked_sub(short_pods * short_size) else {
                break;
            };
            if remainder % seats == 0 {
                let full_pods = remainder / seats;
                // At arity 2 a "short pod" seats one player, which is a bye.
                return if short_size < 2 {
                    RoundPartition {
                        full_pods,
                        short_pods: 0,
                        byes: byes + short_pods,
                    }
                } else {
                    RoundPartition {
                        full_pods,
                        short_pods,
                        byes,
                    }
                };
            }
        }
    }
    // Unreachable: `byes == n` leaves 0 seated, which is a multiple of every
    // pod size. Kept as data rather than a panic so a future arity change
    // cannot turn a seating edge case into a crash in the broker core.
    RoundPartition {
        full_pods: 0,
        short_pods: 0,
        byes: n,
    }
}

/// Every ordered "has already faced" relation in the pairing history.
fn faced_map(history: &[TournamentPairing]) -> HashMap<&str, HashSet<&str>> {
    let mut faced: HashMap<&str, HashSet<&str>> = HashMap::new();
    for pairing in history.iter().filter(|p| p.players.len() > 1) {
        for seat in &pairing.players {
            let entry = faced.entry(seat.as_str()).or_default();
            entry.extend(
                pairing
                    .players
                    .iter()
                    .filter(|other| other.as_str() != seat.as_str())
                    .map(String::as_str),
            );
        }
    }
    faced
}

fn have_faced(faced: &HashMap<&str, HashSet<&str>>, a: &str, b: &str) -> bool {
    faced.get(a).is_some_and(|seen| seen.contains(b))
}

/// Number of already-played pairs inside one pod — the quantity the
/// swap-repair pass drives down.
fn pod_conflicts(pod: &[&str], faced: &HashMap<&str, HashSet<&str>>) -> usize {
    let mut conflicts = 0;
    for (i, left) in pod.iter().enumerate() {
        for right in pod.iter().skip(i + 1) {
            if have_faced(faced, left, right) {
                conflicts += 1;
            }
        }
    }
    conflicts
}

/// Removes `count` players from `pool`, preferring — from the bottom of the
/// standings upward — those for whom `already` is false.
///
/// This is the shared fairness selector behind both "who takes a bye" and
/// "who sits in a short pod": MTR sends a bye to the lowest-standing eligible
/// player, and MSTR asks that a player be shorted at most once per event. The
/// returned players keep standings order.
fn select_fair(
    pool: &mut Vec<String>,
    count: usize,
    already: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut chosen: Vec<usize> = Vec::with_capacity(count);
    for (index, key) in pool.iter().enumerate().rev() {
        if chosen.len() == count {
            break;
        }
        if !already(key) {
            chosen.push(index);
        }
    }
    // Not enough never-shorted players: fill the rest from the bottom.
    if chosen.len() < count {
        for index in (0..pool.len()).rev() {
            if chosen.len() == count {
                break;
            }
            if !chosen.contains(&index) {
                chosen.push(index);
            }
        }
    }
    chosen.sort_unstable();
    let mut picked: Vec<String> = chosen
        .iter()
        .rev()
        .map(|index| pool.remove(*index))
        .collect();
    picked.reverse();
    picked
}

/// Greedy top-to-bottom assignment into pods of the given sizes, skipping any
/// candidate that would create a repeated *pair* (not merely a repeated full
/// pod — two players who have met before still count as a rematch even if the
/// rest of the pod is new).
fn greedy_assign<'a>(
    order: &[&'a str],
    sizes: &[usize],
    faced: &HashMap<&str, HashSet<&str>>,
) -> Vec<Vec<&'a str>> {
    let mut remaining: Vec<&'a str> = order.to_vec();
    let mut pods: Vec<Vec<&'a str>> = Vec::with_capacity(sizes.len());
    for &size in sizes {
        let mut pod: Vec<&'a str> = Vec::with_capacity(size);
        while pod.len() < size && !remaining.is_empty() {
            let index = if pod.is_empty() {
                0
            } else {
                remaining
                    .iter()
                    .position(|candidate| {
                        pod.iter()
                            .all(|seated| !have_faced(faced, seated, candidate))
                    })
                    // Every remaining candidate is a rematch for this pod;
                    // seat the highest-standing one and let the repair pass
                    // below try to trade it away.
                    .unwrap_or(0)
            };
            pod.push(remaining.remove(index));
        }
        pods.push(pod);
    }
    pods
}

/// MSTR's repair step: iteratively swap a player out of a pod carrying a
/// rematch with a player from another pod, keeping any swap that strictly
/// lowers the total number of repeated pairs.
///
/// Pod sizes are preserved (a swap is a straight exchange), and every accepted
/// swap strictly decreases a non-negative integer total, so this terminates.
/// Swaps against pods both above and below are considered: a rematch forced
/// into the *last* pod by the greedy pass can only be repaired upward.
fn repair_rematches(pods: &mut [Vec<&str>], faced: &HashMap<&str, HashSet<&str>>) {
    loop {
        let mut improved = false;
        'search: for i in 0..pods.len() {
            if pod_conflicts(&pods[i], faced) == 0 {
                continue;
            }
            for j in 0..pods.len() {
                if i == j {
                    continue;
                }
                let before = pod_conflicts(&pods[i], faced) + pod_conflicts(&pods[j], faced);
                for x in 0..pods[i].len() {
                    for y in 0..pods[j].len() {
                        let moved_out = pods[i][x];
                        let moved_in = pods[j][y];
                        pods[i][x] = moved_in;
                        pods[j][y] = moved_out;
                        let after = pod_conflicts(&pods[i], faced) + pod_conflicts(&pods[j], faced);
                        if after < before {
                            improved = true;
                            break 'search;
                        }
                        pods[i][x] = moved_out;
                        pods[j][y] = moved_in;
                    }
                }
            }
        }
        if !improved {
            break;
        }
    }
}

/// Builds one Swiss round from a standings-ordered active player list.
///
/// A free function, deliberately: it is the whole pairing algorithm and is
/// unit-testable in isolation from any [`TournamentManager`] mutation. Steps,
/// in order:
///
/// 1. Partition the field into full pods, short pods and byes
///    ([`partition_round`]).
/// 2. Choose the bye recipients, preferring players who have not had one
///    ([`had_bye`]), from the bottom of the standings.
/// 3. Choose the short-pod occupants, preferring players who have not been
///    shorted ([`had_short_pod`]), from the bottom of what is left — spread
///    across however many short pods the round actually needs, not just one.
/// 4. Greedily assign the remainder top-to-bottom into pods, rejecting any
///    repeated pair.
/// 5. Repair any rematch the greedy pass could not avoid by swapping with
///    another pod.
///
/// Byes are emitted already resolved as [`PairingOutcome::Bye`] — there is
/// nothing to report for them.
pub fn build_swiss_round(
    standings_order: &[String],
    arity: MatchArity,
    history: &[TournamentPairing],
    round: u32,
    first_id: PairingId,
) -> Vec<TournamentPairing> {
    let partition = partition_round(standings_order.len(), arity);
    let seats = usize::from(arity.get());
    let short_size = usize::from(arity.short_pod_size());

    let mut pool: Vec<String> = standings_order.to_vec();
    let bye_players = select_fair(&mut pool, partition.byes, |key| had_bye(key, history));
    let short_players = select_fair(&mut pool, partition.short_pods * short_size, |key| {
        had_short_pod(key, arity, history)
    });

    // Full pods take the top of the standings; the short pods sit at the
    // bottom, which is where the fairness selector just placed their
    // occupants.
    let mut order: Vec<&str> = pool.iter().map(String::as_str).collect();
    order.extend(short_players.iter().map(String::as_str));
    let mut sizes = vec![seats; partition.full_pods];
    sizes.resize(partition.full_pods + partition.short_pods, short_size);

    let faced = faced_map(history);
    let mut pods = greedy_assign(&order, &sizes, &faced);
    repair_rematches(&mut pods, &faced);

    let mut next_id = first_id;
    let mut pairings: Vec<TournamentPairing> = pods
        .into_iter()
        .map(|pod| {
            let pairing = TournamentPairing {
                id: next_id,
                round,
                players: pod.into_iter().map(str::to_string).collect(),
                outcome: None,
            };
            next_id += 1;
            pairing
        })
        .collect();

    for player in bye_players {
        pairings.push(TournamentPairing {
            id: next_id,
            round,
            players: vec![player],
            outcome: Some(PairingOutcome::Bye),
        });
        next_id += 1;
    }
    pairings
}

/// Smallest field [`BracketShape::SingleElimination`] accepts. MTR Appendix E
/// documents the 4-8 player single-elimination cut; 2 and 3 are the degenerate
/// finals and semifinal-plus-bye fields the same seeded formula already covers
/// with no extra machinery, and [`MatchArity::HEAD_TO_HEAD`] is itself 2, so a
/// two-player "bracket" is simply a finals match with nothing to reject.
pub const SINGLE_ELIMINATION_MIN_PLAYERS: usize = 2;

/// Largest field [`BracketShape::SingleElimination`] accepts — the top of MTR
/// Appendix E's single-elimination cut. Larger fields run Swiss, whose
/// round-count default (`default_total_rounds`) covers 9 players upward.
pub const SINGLE_ELIMINATION_MAX_PLAYERS: usize = 8;

/// Builds one single-elimination round. Head-to-head only (enforced at
/// construction), for any field from [`SINGLE_ELIMINATION_MIN_PLAYERS`] to
/// [`SINGLE_ELIMINATION_MAX_PLAYERS`] — the whole contiguous MTR Appendix E
/// range, not only the power-of-two counts.
///
/// Round 1 rounds the field up to the next power of two and applies the same
/// standard `i` versus `slots - 1 - i` seeding the power-of-two case already
/// used; the slots past the end of the field are empty, so a seat drawn
/// against one is emitted as an already-resolved [`PairingOutcome::Bye`] —
/// the same bye representation the Swiss path uses, not a second one. Because
/// the empty slots sit at the *bottom* of the seeding, the byes land on the
/// *top* seeds. That is the defining property of a seeded bracket (the best
/// finishers get the shortest path) and is deliberately the opposite of the
/// Swiss bye rule in [`build_swiss_round`], where a bye is a free win handed
/// to the bottom of the standings precisely to keep it away from the leader.
///
/// Later rounds pair the winners of adjacent prior-round matches. A bye's
/// winner is its single occupant ([`TournamentPairing::winner`]), so a bye
/// recipient advances through exactly the same path as a match winner with no
/// special case. A prior round that is unreported or drawn has no winner to
/// advance, which is an error rather than a silently dropped seat.
pub fn build_single_elimination_round(
    standings_order: &[String],
    history: &[TournamentPairing],
    round: u32,
    first_id: PairingId,
) -> Result<Vec<TournamentPairing>, String> {
    let pods: Vec<Vec<String>> = if round <= 1 {
        let n = standings_order.len();
        if !(SINGLE_ELIMINATION_MIN_PLAYERS..=SINGLE_ELIMINATION_MAX_PLAYERS).contains(&n) {
            return Err(format!(
                "Single-elimination brackets support {SINGLE_ELIMINATION_MIN_PLAYERS}-{SINGLE_ELIMINATION_MAX_PLAYERS} players (MTR Appendix E's 4-8 cut, plus the degenerate 2- and 3-player finals); got {n}"
            ));
        }
        let slots = n.next_power_of_two();
        (0..slots / 2)
            .map(|i| match standings_order.get(slots - 1 - i) {
                Some(lower_seed) => vec![standings_order[i].clone(), lower_seed.clone()],
                // The opposing slot is past the end of the field: this seat
                // draws a bye rather than an opponent.
                None => vec![standings_order[i].clone()],
            })
            .collect()
    } else {
        let previous: Vec<&TournamentPairing> =
            history.iter().filter(|p| p.round == round - 1).collect();
        if previous.len() < 2 {
            return Err(
                "Single-elimination bracket is already decided - no further round to pair"
                    .to_string(),
            );
        }
        let mut winners = Vec::with_capacity(previous.len());
        for pairing in previous {
            let winner = pairing.winner().ok_or_else(|| {
                format!(
                    "Pairing {} has no winner yet - single elimination cannot advance",
                    pairing.id
                )
            })?;
            winners.push(winner.to_string());
        }
        winners.chunks(2).map(<[String]>::to_vec).collect()
    };

    Ok(pods
        .into_iter()
        .enumerate()
        .map(|(offset, players)| {
            // A one-seat pairing is a bye and nothing else — the same
            // predicate `had_bye` derives from, so there is no second
            // representation to keep in sync. Only round 1 can produce one:
            // every later round pairs a power-of-two count of winners.
            let outcome = (players.len() == 1).then_some(PairingOutcome::Bye);
            TournamentPairing {
                id: first_id + offset as PairingId,
                round,
                players,
                outcome,
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// TournamentManager
// ---------------------------------------------------------------------------

/// What one [`TournamentManager::check_expired`] sweep did to a tournament.
///
/// Plain domain data, deliberately: `Outbound`/`LobbyServerMessage` live in
/// `broker.rs`/`protocol.rs`, and wrapping these into them is
/// `Broker::reap_expired`'s job (PR 2) — exactly the split that already exists
/// between [`crate::lobby::LobbyManager::check_expired`]'s plain `Vec<String>`
/// and the broker's `LobbyGameRemoved` fan-out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TournamentExpiryEvent {
    /// The record was removed: a stale `Registration`, or a terminal
    /// tournament past its retention window.
    Deleted(String),
    /// An `InProgress` tournament went inactive and is now
    /// [`TournamentStatus::Abandoned`]. The record and its full pairing and
    /// standings history are preserved.
    Abandoned(String),
}

/// Per-EVENT deck budget: the summed encoded bytes of a *single* tournament's
/// retained decks, enforced at [`TournamentManager::submit_deck`] admission. This
/// is the event-isolation gate. The public Worker routes every tournament to one
/// global lobby instance, entrant keys are caller-chosen, and a Swiss field is
/// unbounded — so without a per-event cap the entrants of one live event could
/// consume capacity other live events need. Capping each event at 512 KiB — eight
/// entrants at the [`MAX_SINGLE_DECK_ENCODED_BYTES`] abuse ceiling, or ~34
/// legitimate ~15 KB decks — makes each event's deck footprint wholly its own: an
/// event whose legitimate field exceeds this (a very large Swiss) refuses only its
/// own later submissions, and no other event is ever counted against it. There is
/// no shared cross-event deck pool (an earlier design summed decks across all
/// events against one cap, which handed a shared budget to whichever submission
/// arrived first). The complementary bound is on the *total* persisted value — the
/// whole broker under one Durable Object key — enforced on the complete snapshot
/// by the caller against [`crate::broker::MAX_SNAPSHOT_ENCODED_BYTES`], because
/// entrant/pairing metadata in that same value grows independently of deck bytes
/// and no deck sub-budget can bound it. Measured in [`retained_deck_charge`], the
/// same unit the persistence boundary's deck reservation is charged in.
pub const MAX_EVENT_DECK_ENCODED_BYTES: usize = 8 * MAX_SINGLE_DECK_ENCODED_BYTES;

/// Per-deck ceiling on a single entrant's encoded deck, enforced at
/// [`TournamentManager::submit_deck`] admission before the per-event check. The
/// per-event budget alone lets one entrant submit a deck sized to the entire event
/// budget and so deny every other entrant in the event a submission. This caps any
/// one deck at 1/8 of [`MAX_EVENT_DECK_ENCODED_BYTES`], guaranteeing at least eight
/// entrants can always submit per event while sitting far above any
/// legitimate deck: a full Commander or Oathbreaker deck with a printing for every
/// card encodes to ~15 KB, an oversized supplementary deck to well under 64 KB. It
/// is an abuse ceiling, not an expected size. Measured in the same
/// [`retained_deck_charge`] as the per-event budget, so eight decks at this ceiling
/// fill the event budget exactly.
pub const MAX_SINGLE_DECK_ENCODED_BYTES: usize = 64 * 1024;

/// What a retained deck adds to its entrant record beyond its own encoding: the
/// `,"deck":` member (the field is skipped while no deck is held, so a record
/// restored from a released snapshot re-serializes byte for byte).
const DECK_FIELD_ENCODED_OVERHEAD_BYTES: usize = ",\"deck\":".len();

/// The exact byte cost `deck` adds to the persisted broker snapshot when an
/// entrant retains it: its `serde_json` encoding plus the
/// [`DECK_FIELD_ENCODED_OVERHEAD_BYTES`] of the `deck` member that holds it. The
/// one unit every deck limit is checked in — the per-deck cap, the per-event
/// budget and the persistence boundary's deck reservation
/// ([`TournamentMeta::retained_deck_bytes`]) — so a deck admission accepts can
/// never be charged more by the reservation. Encoded with the same codec the
/// lobby Durable Object snapshots the whole broker with
/// ([`Broker::snapshot_json`](crate::Broker::snapshot_json), the ASCII-only codec
/// in [`crate::snapshot_codec`]). Charging the encoded form — not a hand-picked
/// subset of fields — counts every persisted field (the `printings` sidecar
/// included, which a name-list sum omits entirely), JSON string escaping and
/// per-entry / collection overhead, and stays correct when `DeckData` grows a
/// field. Serialization is infallible for `DeckData`; a
/// hypothetical failure charges `usize::MAX`, so the budget check refuses rather
/// than under-counts.
pub(crate) fn retained_deck_charge(deck: &DeckData) -> usize {
    crate::snapshot_codec::encoded_len(deck).saturating_add(DECK_FIELD_ENCODED_OVERHEAD_BYTES)
}

/// The pure registry of tournaments, mirroring
/// [`crate::lobby::LobbyManager`]'s manager-owns-state shape.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TournamentManager {
    tournaments: HashMap<String, TournamentMeta>,
}

impl TournamentManager {
    pub fn new() -> Self {
        Self {
            tournaments: HashMap::new(),
        }
    }

    pub fn get(&self, code: &str) -> Option<&TournamentMeta> {
        self.tournaments.get(code)
    }

    pub fn len(&self) -> usize {
        self.tournaments.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tournaments.is_empty()
    }

    /// Every tournament this manager holds, in unspecified order.
    ///
    /// Deliberately unfiltered: it yields terminal and abandoned events
    /// alongside live ones, because "which tournaments are interesting" is a
    /// caller's question and differs per call site. Callers that need a stable
    /// order (e.g. building a `TournamentListUpdate`) sort the result
    /// themselves — this makes no ordering promise, matching
    /// [`std::collections::HashMap::values`]'s own contract, which it wraps
    /// directly.
    ///
    /// Returns an opaque iterator rather than a concrete `Values` or a
    /// materialized `Vec` so the storage behind it stays an implementation
    /// detail, the same way [`Self::get`]/[`Self::len`] keep the map itself
    /// private.
    pub fn iter(&self) -> impl Iterator<Item = &TournamentMeta> {
        self.tournaments.values()
    }

    /// Mutable access to one event's record, for test fixtures that must build
    /// a persisted state the protocol itself would not reach byte for byte.
    #[cfg(test)]
    pub(crate) fn fixture_meta_mut(&mut self, code: &str) -> Option<&mut TournamentMeta> {
        self.tournaments.get_mut(code)
    }

    fn meta_mut(&mut self, code: &str) -> Result<&mut TournamentMeta, String> {
        self.tournaments
            .get_mut(code)
            .ok_or_else(|| format!("Tournament not found: {code}"))
    }

    /// Creates a tournament and returns the minted organizer credential.
    ///
    /// The `code` is caller-supplied, mirroring
    /// [`crate::lobby::LobbyManager::register_game`] exactly rather than
    /// minting one internally. Unlike `register_game`, a duplicate code is
    /// rejected instead of overwriting: silently replacing a tournament would
    /// discard its pairing history.
    pub fn create_tournament(
        &mut self,
        code: &str,
        req: CreateTournamentRequest,
        env: &impl BrokerEnv,
    ) -> Result<MintedCredential, String> {
        if self.tournaments.contains_key(code) {
            return Err(format!("Tournament code already in use: {code}"));
        }
        // v1 ships single elimination for head-to-head only: bracket and
        // advancement semantics for a multi-player pod bracket are an
        // unresolved design question, and rejecting explicitly is better than
        // silently dropping the request's intent.
        if req.bracket == BracketShape::SingleElimination && req.arity != MatchArity::HEAD_TO_HEAD {
            return Err(format!(
                "Single-elimination brackets are head-to-head only in v1; got arity {}",
                req.arity.get()
            ));
        }
        if req.total_rounds == Some(0) {
            return Err("total_rounds override must be at least 1".to_string());
        }
        // CR: best-of-three is inherently 2-player; MSTR pods are single-game.
        // An explicit Bo3 at any arity other than head-to-head is a contradiction
        // the organizer cannot see the outcome of, rejected at the boundary like
        // the single-elimination gate above. `None` and `Bo1` are fine at every
        // arity; the resolve below fills a `None`.
        if req.match_type == Some(MatchType::Bo3) && req.arity != MatchArity::HEAD_TO_HEAD {
            return Err(format!(
                "Best-of-three is head-to-head only (pods are single-game); got arity {}",
                req.arity.get()
            ));
        }
        let match_type = req
            .match_type
            .unwrap_or_else(|| default_match_type(req.arity));
        let now = env.now_ms() / 1000;
        let (organizer_token, minted) = TournamentCredential::mint(env);
        self.tournaments.insert(
            code.to_string(),
            TournamentMeta {
                code: code.to_string(),
                name: req.name,
                organizer_token,
                arity: req.arity,
                scoring: req.scoring,
                bracket: req.bracket,
                total_rounds_override: req.total_rounds,
                // Nothing is latched until round 1 is paired: no round has
                // been scheduled yet, and the field is still empty.
                resolved_total_rounds: None,
                plus_rounds: req.plus_rounds,
                format: req.format,
                match_type,
                current_round: 0,
                status: TournamentStatus::Registration,
                players: Vec::new(),
                pairings: Vec::new(),
                hosted: BTreeMap::new(),
                created_at: now,
                last_activity_at: now,
            },
        );
        Ok(minted)
    }

    /// Registers a player and returns the minted player credential. Joins are
    /// accepted only while the tournament is still in `Registration`: a field
    /// that grows after pairings exist would invalidate the round count and
    /// the standings already computed against it.
    pub fn join_tournament(
        &mut self,
        code: &str,
        player_key: &str,
        display_name: &str,
        env: &impl BrokerEnv,
    ) -> Result<MintedCredential, String> {
        let now = env.now_ms() / 1000;
        let (player_token, minted) = TournamentCredential::mint(env);
        let meta = self.meta_mut(code)?;
        if meta.status != TournamentStatus::Registration {
            return Err(format!(
                "Tournament {code} is no longer accepting entries (status {:?})",
                meta.status
            ));
        }
        if meta.player(player_key).is_some() {
            return Err(format!("Player {player_key} has already joined {code}"));
        }
        meta.players.push(TournamentPlayer {
            player_key: player_key.to_string(),
            player_token,
            display_name: display_name.to_string(),
            dropped: false,
            deck: None,
        });
        meta.last_activity_at = now;
        Ok(minted)
    }

    /// Renew one credential: either MINT a fresh secret from the presented
    /// current one, or idempotently REPLAY the last rotation when `presented` is
    /// that rotation's superseded secret and `nonce` matches. Delegates the
    /// decision to [`TournamentCredential::renew`] / [`TournamentCredential::renew_kind`].
    ///
    /// **Recoverable, but never a takeover.** A minting rotation requires the
    /// live CURRENT secret; presenting a superseded secret can only replay the
    /// one rotation it fed (returning the already-committed current secret,
    /// minting nothing) and only with that rotation's nonce. So a lost renewal
    /// reply is recovered by the client retrying with the same token+nonce, while
    /// a holder of a merely-stolen superseded secret can neither mint a new
    /// credential nor obtain the current one — the legitimate holder's authority
    /// stays put. The client mints `nonce`; see the client renew path.
    ///
    /// `role` is the [`TournamentRole`] axis rather than two sibling methods,
    /// per "parameterize, don't proliferate".
    ///
    /// A dropped entrant is refused, at the same point and for the same reason
    /// the broker's player authority refuses one: a drop is permanent, so that
    /// player's credential must stop authorizing *anything*, and renewing it
    /// would be the one operation that outlived the drop.
    ///
    /// Deliberately does **not** bump `last_activity_at`. Rotation replaces an
    /// authority; it changes nothing about the event, and counting it as
    /// activity would hand any credential holder — including one who has
    /// stopped participating — a lever to push back the staleness reaper
    /// indefinitely. That is the same reasoning [`Self::drop_player`]'s
    /// re-drop refusal already records.
    ///
    /// Deliberately not gated on [`TournamentStatus`] either. A terminal
    /// tournament admits no action, so a rotated credential there authorizes
    /// nothing; refusing rotation would add a special case that buys nothing.
    pub fn renew_credential(
        &mut self,
        code: &str,
        role: TournamentRole,
        presented: &str,
        nonce: &str,
        env: &impl BrokerEnv,
    ) -> Result<MintedCredential, String> {
        let now_ms = env.now_ms();
        let meta = self.meta_mut(code)?;
        let outcome = match role {
            TournamentRole::Organizer => meta.organizer_token.renew(presented, nonce, env),
            TournamentRole::Player => {
                // Resolve which entrant owns the presented token BEFORE taking the
                // &mut borrow to renew it. The probe recognises both a current
                // secret (a fresh rotation) and a superseded-secret + nonce pair
                // (a lost-reply replay), so a retry is attributed to its owner
                // rather than read as a mismatch. Resolving to an owner — not just
                // "some valid token exists" — is what stops one entrant renewing
                // another's credential.
                let mut expired = false;
                let idx = meta.players.iter().position(|p| {
                    match p.player_token.renew_kind(presented, nonce, now_ms) {
                        RenewKind::Mintable | RenewKind::Replayable => true,
                        RenewKind::Expired => {
                            expired = true;
                            false
                        }
                        RenewKind::Mismatch => false,
                    }
                });
                let Some(idx) = idx else {
                    return Err(if expired {
                        format!(
                            "Player credential for tournament {code} has expired and can no longer be renewed"
                        )
                    } else {
                        format!("Invalid player token for tournament {code}")
                    });
                };
                if meta.players[idx].dropped {
                    return Err(format!("Player has dropped from tournament {code}"));
                }
                meta.players[idx].player_token.renew(presented, nonce, env)
            }
        };
        match outcome {
            RenewOutcome::Minted(minted) | RenewOutcome::Replayed(minted) => Ok(minted),
            RenewOutcome::Expired => Err(match role {
                TournamentRole::Organizer => format!(
                    "Organizer credential for tournament {code} has expired and can no longer be renewed"
                ),
                TournamentRole::Player => format!(
                    "Player credential for tournament {code} has expired and can no longer be renewed"
                ),
            }),
            RenewOutcome::Mismatch => Err(match role {
                TournamentRole::Organizer => {
                    format!("Invalid organizer token for tournament {code}")
                }
                TournamentRole::Player => format!("Invalid player token for tournament {code}"),
            }),
        }
    }

    /// Generates the next round's pairings and returns their ids.
    ///
    /// Standings order is recomputed fresh from the pairing history on every
    /// call, so a correction to an earlier round is reflected in the next
    /// round's seeding without any cache to invalidate.
    ///
    /// Refuses to pair a new round while any pairing is still unresolved (see
    /// [`TournamentMeta::first_unresolved_pairing`]) — the "a round is
    /// finished before the next one is paired" invariant is enforced here
    /// rather than merely assumed by the seeding that depends on it.
    ///
    /// Also refuses to pair past [`TournamentMeta::total_rounds`]. The
    /// asymmetry with [`Self::complete_tournament`] — which is deliberately
    /// *not* gated on the round count — is intentional and runs in one
    /// direction only: an organizer may end an event *early*, but the
    /// scheduled length is a ceiling, not a suggestion. Without this guard an
    /// event created with `total_rounds: Some(1)` could settle round 1 and
    /// then pair round 2, 3, ... indefinitely, which would make both the
    /// override and the advertised default ([`default_total_rounds`]) purely
    /// decorative.
    ///
    /// Because that ceiling binds, this is also where an unset default stops
    /// being live: pairing round 1 latches the computed count into
    /// [`TournamentMeta::resolved_total_rounds`]. The default is keyed on the
    /// *active* player count, so without the latch a mid-event drop would
    /// recompute it downward and this very guard would refuse a round the
    /// bracket still owes — a 3-player single-elimination event losing its
    /// final being the sharp case.
    ///
    /// The three guards are ordered most- to least-permanent, so the first
    /// error a caller sees is the one that actually describes their
    /// situation: terminal status (the tournament is over), then the round
    /// ceiling (no further round is scheduled, and settling pairings will
    /// never change that), then an unresolved pairing (transient — report it
    /// and retry).
    pub fn generate_pairings(
        &mut self,
        code: &str,
        env: &impl BrokerEnv,
    ) -> Result<Vec<PairingId>, String> {
        let now = env.now_ms() / 1000;
        let meta = self.meta_mut(code)?;
        // `TournamentMeta::open_actions` is the single authority for whether
        // this action is admitted at all; it is also what the wire carries, so
        // this refusal and the value a client was shown cannot disagree.
        // `StartRound` is withheld only for a terminal status, which is what
        // makes the message below unconditionally accurate.
        if !meta.open_actions().contains(&TournamentAction::StartRound) {
            return Err(format!(
                "Tournament {code} is no longer running (status {:?})",
                meta.status
            ));
        }
        // The scheduled length is a ceiling. `total_rounds()` is the single
        // authority for it — the organizer's override if set, else the
        // computed default latched when round 1 was paired, else (before
        // round 1 exists) that default resolved against the live field — so
        // this guard cannot drift from the count clients are shown or from
        // the one `complete_tournament`'s rationale refers to.
        //
        // A `total_rounds()` of 0 is a single-elimination field below
        // `SINGLE_ELIMINATION_MIN_PLAYERS`: "there is no bracket to run", per
        // `default_total_rounds`. Refusing it here agrees with
        // `build_single_elimination_round`, which rejects the same field a few
        // lines below; this guard simply reaches it first.
        let total_rounds = meta.total_rounds();
        if meta.current_round >= total_rounds {
            return Err(format!(
                "Tournament {code} cannot pair round {} - it is scheduled for {total_rounds} round(s) and is already at round {}",
                meta.current_round + 1,
                meta.current_round
            ));
        }
        if let Some(pending) = meta.first_unresolved_pairing() {
            return Err(format!(
                "Tournament {code} cannot pair round {} - pairing {} in round {} has no result yet",
                meta.current_round + 1,
                pending.id,
                pending.round
            ));
        }
        let round = meta.current_round + 1;
        let first_id = meta
            .pairings
            .iter()
            .map(|p| p.id)
            .max()
            .map_or(0, |m| m + 1);
        let order: Vec<String> = meta
            .standings()
            .into_iter()
            .filter(|row| !row.dropped)
            .map(|row| row.player_key)
            .collect();

        let generated = match meta.bracket {
            BracketShape::Swiss => {
                build_swiss_round(&order, meta.arity, &meta.pairings, round, first_id)
            }
            BracketShape::SingleElimination => {
                build_single_elimination_round(&order, &meta.pairings, round, first_id)?
            }
        };

        let ids: Vec<PairingId> = generated.iter().map(|p| p.id).collect();
        meta.pairings.extend(generated);
        meta.current_round = round;
        // Latch the computed default the moment round 1 exists, so a later
        // drop cannot shrink the schedule out from under the ceiling above
        // (see [`TournamentMeta::resolved_total_rounds`]). `total_rounds` is
        // the very value this call was authorized against, so the latch and
        // the guard can never disagree about what round 1 was scheduled for.
        //
        // The `is_none()` test is what makes this idempotent, not `round == 1`
        // on its own: the round test states *when* the schedule is fixed, and
        // the `is_none()` test guarantees an already-latched one is never
        // overwritten by a later call. With an override in play there is
        // nothing to latch — the override already wins ahead of this tier and
        // is fixed by the organizer, not derived from the field.
        if round == 1
            && meta.total_rounds_override.is_none()
            && meta.resolved_total_rounds.is_none()
        {
            meta.resolved_total_rounds = Some(total_rounds);
        }
        meta.status = TournamentStatus::InProgress;
        meta.last_activity_at = now;
        Ok(ids)
    }

    /// Records a **seated player's** reported result — the client
    /// `ReportMatchResult` path.
    ///
    /// Replay-safe by construction: this is a single `outcome` write, so a
    /// correction simply overwrites the prior value and every derived view
    /// (standings, opponent history) recomputes from the corrected history on
    /// its next read. Reporting the identical outcome twice is therefore a
    /// no-op rather than an error.
    ///
    /// A [`PairingOutcome::Bye`] or [`PairingOutcome::Forfeit`] is
    /// server-assigned and permanent: a client report cannot overwrite one. A
    /// [`ReportGate::Hosted`] pairing is likewise refused here — its result is
    /// written only by [`Self::report_result_system`].
    pub fn report_result(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        outcome: PodOutcome,
        env: &impl BrokerEnv,
    ) -> Result<(), String> {
        self.report_result_with_authority(
            code,
            pairing_id,
            outcome,
            ReportAuthority::SeatedPlayer,
            env,
        )
    }

    /// Records the **server's** verified outcome for a hosted pairing — the
    /// game-over handoff. This is the only writer admitted through
    /// [`ReportGate::Hosted`]; [`ReportAuthority::System`] is not
    /// wire-constructible, so no client `ReportMatchResult` can reach it.
    /// Otherwise identical to [`Self::report_result`]: same validation, same
    /// replay-safe single write (a re-report is the server's own correction),
    /// same single-elimination draw rule.
    pub fn report_result_system(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        outcome: PodOutcome,
        env: &impl BrokerEnv,
    ) -> Result<(), String> {
        self.report_result_with_authority(code, pairing_id, outcome, ReportAuthority::System, env)
    }

    /// Shared body of [`Self::report_result`] / [`Self::report_result_system`].
    /// The gate ([`TournamentMeta::report_gate`]) is WHO-independent; the one
    /// WHO-dependent conjunct is the `Hosted` arm, which admits `System` and
    /// refuses `SeatedPlayer`.
    fn report_result_with_authority(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        outcome: PodOutcome,
        authority: ReportAuthority,
        env: &impl BrokerEnv,
    ) -> Result<(), String> {
        let now = env.now_ms() / 1000;
        let meta = self.meta_mut(code)?;
        let index = meta
            .pairings
            .iter()
            .position(|p| p.id == pairing_id)
            .ok_or_else(|| format!("Pairing {pairing_id} not found in {code}"))?;
        // `TournamentMeta::report_gate` is the single authority for every
        // conjunct of this gate that does not depend on WHO is asking — the
        // terminal-status check and the outcome-arm check alike — and it is
        // what `PairingView::report_gate` carries, so the wire value and this
        // refusal cannot disagree. The match is exhaustive so a future arm
        // cannot be silently admitted here.
        //
        // The pairing is resolved BEFORE the gate is asked, which is the one
        // ordering difference from the hand-written pair of guards this
        // replaces: a stale id against a finished tournament now answers
        // "pairing not found" rather than "no longer running". Every id a
        // terminal tournament actually holds still answers the latter, because
        // pairings are never pruned.
        // The gate is WHO-independent; authority is the one WHO-dependent
        // conjunct, and it partitions the two reportable gates exactly: a seated
        // player (`SeatedPlayer`) may write only a non-hosted (`Open`) pairing,
        // and the server (`System`) may write only a `Hosted` one. Cross pairs
        // are refused — a client cannot assert a hosted outcome (hiding its
        // report button is a display choice, not an authorization control), and
        // a mistaken `System` handoff cannot write a manual pairing.
        match meta.report_gate(&meta.pairings[index]) {
            ReportGate::Open => {
                if authority == ReportAuthority::System {
                    return Err(format!(
                        "Pairing {pairing_id} is not server-hosted; a system report applies only \
                         to a hosted pairing"
                    ));
                }
            }
            ReportGate::Hosted => {
                if authority == ReportAuthority::SeatedPlayer {
                    return Err(format!(
                        "Pairing {pairing_id} is server-hosted; its result is reported by the \
                         server when the game ends, not by a client"
                    ));
                }
            }
            ReportGate::TournamentNotRunning => {
                return Err(format!(
                    "Tournament {code} is no longer running (status {:?})",
                    meta.status
                ))
            }
            ReportGate::Bye => {
                return Err(format!(
                    "Pairing {pairing_id} is a bye and has no result to report"
                ))
            }
            ReportGate::Forfeit => {
                return Err(format!(
                    "Pairing {pairing_id} was resolved by forfeit and cannot be reported"
                ))
            }
        }
        validate_match_result(
            &meta.pairings[index],
            &outcome,
            &meta.players,
            meta.match_type,
        )?;
        // A single-elimination bracket advances by seeding the next round from
        // this round's winners, and `TournamentPairing::winner()` is `None` for
        // a draw — so a drawn elimination pairing would resolve with no one to
        // advance, stalling the bracket. MTR single-elimination matches are
        // always played to a winner, so reject a draw here rather than accept a
        // result the bracket cannot use. Swiss and pods keep draws (a Swiss draw
        // is a legal 1-point-each result; `validate_match_result` owns the
        // outcome-shape rules, this owns the bracket-advancement rule).
        if meta.bracket == BracketShape::SingleElimination && matches!(outcome, PodOutcome::Draw) {
            return Err(format!(
                "Pairing {pairing_id} is in a single-elimination bracket and cannot be reported \
                 as a draw - it must produce a winner to advance"
            ));
        }
        meta.pairings[index].outcome = Some(PairingOutcome::Reported(outcome));
        meta.last_activity_at = now;
        Ok(())
    }

    /// Records the deck an entrant submits for server-hosted play. The broker
    /// authorizes the presented token down to `player_key` first
    /// ([`crate::broker::Broker::authorize_player`]), exactly as it does for a
    /// match report, so this takes an already-resolved, non-dropped `player_key`.
    /// Refused once the tournament is terminal (nothing left to host); otherwise
    /// it overwrites any prior submission — a player may resubmit until their
    /// pairing is hosted. Pure registration data: no deck legality is enforced
    /// and no `GameState` is touched.
    pub fn submit_deck(
        &mut self,
        code: &str,
        player_key: &str,
        deck: DeckData,
        env: &impl BrokerEnv,
    ) -> Result<(), String> {
        let now = env.now_ms() / 1000;
        let incoming_bytes = retained_deck_charge(&deck);
        // Sum the charge of every OTHER retained deck IN THIS EVENT — for the
        // per-event isolation gate — minus the (code, player_key) slot this
        // submission overwrites, while the registry is still borrowed immutably so
        // the gate below is checked before any mutation. A resubmission replaces its
        // own deck, so its old bytes are excluded here, not double-counted. There is
        // deliberately no cross-event sum: each event's deck budget is isolated, so
        // one live event's footprint never counts against another's. The bound on
        // the *total* persisted value (decks + unbounded entrant/pairing metadata +
        // lobby) is enforced once, on the complete snapshot, by the caller
        // ([`crate::broker::Broker::handle`] against
        // [`crate::broker::MAX_SNAPSHOT_ENCODED_BYTES`]).
        let retained_event_bytes: usize = self
            .tournaments
            .get(code)
            .map(|meta| {
                meta.players
                    .iter()
                    .filter(|p| p.player_key != player_key)
                    .filter_map(|p| p.deck.as_ref().map(retained_deck_charge))
                    .sum()
            })
            .unwrap_or(0);
        let meta = self.meta_mut(code)?;
        if meta.status.is_terminal() {
            return Err(format!(
                "Tournament {code} is no longer running (status {:?})",
                meta.status
            ));
        }
        if meta.pairings.iter().any(|pairing| {
            meta.hosted.contains_key(&pairing.id)
                && pairing.players.iter().any(|key| key == player_key)
        }) {
            return Err(format!(
                "Player {player_key} cannot change their deck after their pairing is hosted"
            ));
        }
        let player = meta
            .players
            .iter_mut()
            .find(|p| p.player_key == player_key)
            .ok_or_else(|| format!("Player {player_key} is not registered in {code}"))?;
        // Individual charge cap: refuse a single deck larger than one entrant's
        // fair share, so no one submission can consume its event's budget and deny
        // every other entrant. Checked before the per-event budget so an abusive
        // payload gets the specific per-deck error.
        if incoming_bytes > MAX_SINGLE_DECK_ENCODED_BYTES {
            return Err(format!(
                "Deck rejected: its encoded size exceeds the per-deck limit \
                 ({MAX_SINGLE_DECK_ENCODED_BYTES} encoded bytes)"
            ));
        }
        // Per-event isolation gate: one tournament's retained decks may not exceed
        // its own budget, so a single live event cannot consume the capacity other
        // live events need — each event's budget is wholly its own. `saturating_add`
        // so a deck that failed to serialize (`usize::MAX`) refuses instead of
        // overflowing. The complementary bound — that the whole persisted broker
        // stays under the single Durable Object key's size ceiling — is enforced on
        // the complete snapshot by the caller, not here, because entrant/pairing
        // metadata in the same value grows independently of deck bytes.
        if retained_event_bytes.saturating_add(incoming_bytes) > MAX_EVENT_DECK_ENCODED_BYTES {
            return Err(format!(
                "Deck rejected: it would exceed this event's deck budget \
                 ({MAX_EVENT_DECK_ENCODED_BYTES} encoded bytes per tournament)"
            ));
        }
        player.deck = Some(deck);
        meta.last_activity_at = now;
        Ok(())
    }

    /// The pairings the server layer may spawn a game for right now: for a
    /// running (non-terminal) tournament, every pending pairing that is both
    /// [`TournamentMeta::is_hosted_eligible`] and
    /// [`TournamentMeta::pairing_decks_submitted`], with each seat's submitted
    /// deck cloned out. Empty for an unknown or terminal tournament.
    ///
    /// This is the single authority for hosting readiness — the server never
    /// re-derives "is this pairing ready" from raw pairing/player state; it asks
    /// here and acts. Idempotency (a pairing already spawned) is the server's own
    /// concern (its `active_matches` map), orthogonal to this readiness gate.
    pub fn hostable_pairings(&self, code: &str) -> Vec<HostablePairing> {
        let Some(meta) = self.tournaments.get(code) else {
            return Vec::new();
        };
        if meta.status.is_terminal() {
            return Vec::new();
        }
        meta.pairings
            .iter()
            .filter(|pairing| {
                pairing.outcome.is_none()
                    && meta.is_hosted_eligible(pairing)
                    && meta.pairing_decks_submitted(pairing)
            })
            .map(|pairing| HostablePairing {
                pairing_id: pairing.id,
                seats: pairing
                    .players
                    .iter()
                    .map(|key| {
                        // `pairing_decks_submitted` above guarantees every seat's
                        // player is registered with `deck.is_some()`, so this
                        // lookup cannot miss.
                        let player = meta
                            .players
                            .iter()
                            .find(|p| &p.player_key == key)
                            .expect("pairing_decks_submitted guarantees a registered player");
                        HostableSeat {
                            player_key: key.clone(),
                            display_name: player.display_name.clone(),
                            deck: player
                                .deck
                                .clone()
                                .expect("pairing_decks_submitted guarantees a submitted deck"),
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    /// Marks `pairing_id` as server-hosted and returns its new host generation,
    /// bumping the generation on a re-host. Refuses a pairing that is not
    /// [`TournamentMeta::is_hosted_eligible`] (wrong bracket/arity/match-type, or
    /// a bye). The server calls this when it spawns (or re-spawns) the pairing's
    /// game; the returned generation is the fence a later, possibly stale,
    /// terminal is checked against. Pure bookkeeping — no `GameState`, no
    /// `game_code` crosses into this core.
    pub fn begin_hosting(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        env: &impl BrokerEnv,
    ) -> Result<u32, String> {
        let now = env.now_ms() / 1000;
        let meta = self.meta_mut(code)?;
        let pairing = meta
            .pairings
            .iter()
            .find(|p| p.id == pairing_id)
            .ok_or_else(|| format!("Pairing {pairing_id} not found in {code}"))?;
        if !meta.is_hosted_eligible(pairing) {
            return Err(format!(
                "Pairing {pairing_id} is not eligible for hosted play \
                 (hosted v1 is Swiss + head-to-head + Bo3)"
            ));
        }
        // Only a reportable pairing may be hosted: reuse the same gate a report
        // goes through, so a bye/forfeit pairing — or any pairing in a terminal
        // tournament — cannot be marked hosted (which would also bump
        // `last_activity_at` and extend a finished event's retention). `Open` is
        // a first host; `Hosted` is a re-host that bumps the generation below.
        match meta.report_gate(pairing) {
            ReportGate::Open | ReportGate::Hosted => {}
            ReportGate::TournamentNotRunning => {
                return Err(format!(
                    "Tournament {code} is no longer running (status {:?})",
                    meta.status
                ))
            }
            ReportGate::Bye => {
                return Err(format!(
                    "Pairing {pairing_id} is a bye and cannot be hosted"
                ))
            }
            ReportGate::Forfeit => {
                return Err(format!(
                    "Pairing {pairing_id} was resolved by forfeit and cannot be hosted"
                ))
            }
        }
        // The hosted marker is durable provenance — never removed once set. A
        // pairing that is (or has been) server-hosted stays `ReportGate::Hosted`
        // for the life of the tournament, so a client can never overwrite the
        // server's verified result even after the game is torn down, and the
        // generation is monotonic across re-hosts: there is no teardown that
        // could reset it and let a stale terminal from an earlier game match a
        // later host. Freeing the live game is the server layer's concern (its
        // own `active_matches`), separate from this provenance.
        let generation = meta
            .hosted
            .get(&pairing_id)
            .map_or(1, |h| h.generation.saturating_add(1));
        meta.hosted.insert(pairing_id, HostedMatch { generation });
        // Only a pairing's first table is activity when it opens. Any table
        // counts again once an entrant sits down at it
        // ([`Self::note_hosted_play`]), so tables nobody sits at cannot keep
        // an otherwise idle event from being abandoned.
        if generation == 1 {
            meta.last_activity_at = now;
        }
        Ok(generation)
    }

    /// An entrant has sat down at hosted pairing `pairing_id`'s table: that is
    /// play in the event, so its inactivity clock restarts. Opening a later
    /// table does not count ([`Self::begin_hosting`]), so only a table someone
    /// sits at keeps an event from being abandoned. A pairing that is not live
    /// on a hosted table ([`TournamentMeta::is_live_hosted`]) is left alone.
    /// True when the clock was restarted.
    pub fn note_hosted_play(
        &mut self,
        code: &str,
        pairing_id: PairingId,
        env: &impl BrokerEnv,
    ) -> bool {
        let now = env.now_ms() / 1000;
        let Some(meta) = self.tournaments.get_mut(code) else {
            return false;
        };
        if !meta
            .pairing(pairing_id)
            .is_some_and(|pairing| meta.is_live_hosted(pairing))
        {
            return false;
        }
        meta.last_activity_at = meta.last_activity_at.max(now);
        true
    }

    /// The current host generation for `pairing_id`, or `None` if it is not
    /// hosted. The server compares a terminal's generation against this to fence
    /// out a stale game (the current-game fence).
    pub fn hosting_generation(&self, code: &str, pairing_id: PairingId) -> Option<u32> {
        self.tournaments
            .get(code)
            .and_then(|meta| meta.hosted.get(&pairing_id))
            .map(|h| h.generation)
    }

    /// Marks a player dropped and auto-settles any pending pairing the drop
    /// leaves with exactly one active player.
    ///
    /// * Head-to-head: the remaining player is awarded
    ///   [`PairingOutcome::Forfeit`] immediately.
    /// * Pod with two or more active players left: unaffected — the remaining
    ///   players still play it out and report a real result.
    /// * Pod reduced to exactly one active player: the same forfeit, the
    ///   head-to-head rule generalized.
    /// * A pairing that already has an outcome is never retroactively altered.
    ///
    /// A pairing every one of whose players has dropped is left pending: there
    /// is no active player to credit, and a dropped player must never be
    /// credited a win.
    ///
    /// The scan covers every *unresolved* pairing this player is seated in,
    /// not only [`TournamentMeta::current_round`]'s. Round advancement now
    /// refuses to leave an unresolved pairing behind
    /// ([`TournamentMeta::first_unresolved_pairing`]), so in practice only the
    /// current round can hold one — but the rule "a drop settles any pairing
    /// it reduces to a single active player" is unconditionally correct and
    /// does not need that invariant to hold in order to be right.
    ///
    /// A drop shrinks the active field but never the schedule: once round 1
    /// has been paired, [`TournamentMeta::total_rounds`] reads the count
    /// latched then ([`TournamentMeta::resolved_total_rounds`]), so the rounds
    /// the remaining players are still owed stay generatable.
    pub fn drop_player(
        &mut self,
        code: &str,
        player_key: &str,
        env: &impl BrokerEnv,
    ) -> Result<(), String> {
        let now = env.now_ms() / 1000;
        let meta = self.meta_mut(code)?;
        // Same single authority as `generate_pairings` above. `Drop` is
        // withheld only for a terminal status, so this message is
        // unconditionally accurate.
        if !meta.open_actions().contains(&TournamentAction::Drop) {
            return Err(format!(
                "Tournament {code} is no longer running (status {:?})",
                meta.status
            ));
        }
        let player = meta
            .players
            .iter_mut()
            .find(|p| p.player_key == player_key)
            .ok_or_else(|| format!("Player {player_key} is not in {code}"))?;
        player.dropped = true;

        let dropped: HashSet<&str> = meta
            .players
            .iter()
            .filter(|p| p.dropped)
            .map(|p| p.player_key.as_str())
            .collect();
        let mut forfeits: Vec<(usize, String)> = Vec::new();
        for (index, pairing) in meta.pairings.iter().enumerate() {
            if pairing.outcome.is_some() || !pairing.seats(player_key) {
                continue;
            }
            let mut active = pairing
                .players
                .iter()
                .filter(|key| !dropped.contains(key.as_str()));
            if let (Some(survivor), None) = (active.next(), active.next()) {
                forfeits.push((index, survivor.clone()));
            }
        }
        for (index, winner) in forfeits {
            meta.pairings[index].outcome = Some(PairingOutcome::Forfeit { winner });
        }
        meta.last_activity_at = now;
        Ok(())
    }

    /// Freezes a tournament as [`TournamentStatus::Completed`] — every
    /// pairing resolved, and the organizer choosing to stop here. Terminal:
    /// no further mutation is accepted, and the 30-day retention clock starts
    /// now.
    ///
    /// Refused while any pairing is still unresolved, through the same
    /// [`TournamentMeta::first_unresolved_pairing`] authority
    /// [`Self::generate_pairings`] uses: completing is terminal, and a
    /// tournament frozen with a pending pairing could never report it
    /// afterwards, leaving a permanently unfinished record whose final
    /// standings are wrong by exactly that match.
    ///
    /// Deliberately *not* gated on `current_round >= total_rounds()`. The
    /// design leaves round count an organizer-overridable default
    /// ([`default_total_rounds`], MTR Appendix E), so an organizer cutting an
    /// event short once the current round is settled — a concession, a
    /// venue closing, a top-cut decided early — is a legitimate call the
    /// organizer already owns, not an invariant violation. "Every pairing has
    /// a result" is the property that actually keeps the record honest.
    ///
    /// Refused during [`TournamentStatus::Registration`] as well, through
    /// [`TournamentMeta::open_actions`], which withholds
    /// [`TournamentAction::EndTournament`] there — see that method for why an
    /// event that never paired a round has nothing to complete.
    pub fn complete_tournament(&mut self, code: &str, env: &impl BrokerEnv) -> Result<(), String> {
        let now = env.now_ms() / 1000;
        let meta = self.meta_mut(code)?;
        // The single authority decides WHETHER; the branch below chooses only
        // the prose, because the two situations `open_actions` withholds this
        // action for are opposite ends of the lifecycle and one message cannot
        // describe both.
        if !meta
            .open_actions()
            .contains(&TournamentAction::EndTournament)
        {
            return Err(if meta.status.is_terminal() {
                format!(
                    "Tournament {code} is already finished (status {:?})",
                    meta.status
                )
            } else {
                format!(
                    "Tournament {code} has not started, so there is nothing to complete (status {:?})",
                    meta.status
                )
            });
        }
        if let Some(pending) = meta.first_unresolved_pairing() {
            return Err(format!(
                "Tournament {code} cannot be completed - pairing {} in round {} has no result yet",
                pending.id, pending.round
            ));
        }
        meta.status = TournamentStatus::Completed;
        // Reclaim retained decks the moment the event is terminal — nothing can be
        // hosted again, so they stop charging this event's deck budget and the
        // complete-snapshot bound.
        meta.release_retained_decks();
        meta.last_activity_at = now;
        Ok(())
    }

    /// One sweep implementing all three lifecycle rules, keyed off the same
    /// `last_activity_at` every mutation and status transition bumps:
    ///
    /// 1. `Registration` idle past [`REGISTRATION_TIMEOUT_SECS`] — deleted.
    /// 2. `InProgress` idle past [`IN_PROGRESS_ABANDON_SECS`] — transitioned
    ///    to `Abandoned`, record preserved.
    /// 3. `Completed`/`Abandoned` past [`TERMINAL_RETENTION_SECS`] — deleted.
    ///
    /// Returns plain domain data; see [`TournamentExpiryEvent`].
    pub fn check_expired(&mut self, env: &impl BrokerEnv) -> Vec<TournamentExpiryEvent> {
        let now = env.now_ms() / 1000;
        let mut events = Vec::new();
        self.tournaments.retain(|code, meta| {
            let idle = now.saturating_sub(meta.last_activity_at);
            match meta.status {
                TournamentStatus::Registration => {
                    if idle > REGISTRATION_TIMEOUT_SECS {
                        events.push(TournamentExpiryEvent::Deleted(code.clone()));
                        return false;
                    }
                }
                TournamentStatus::InProgress => {
                    if idle > IN_PROGRESS_ABANDON_SECS {
                        meta.status = TournamentStatus::Abandoned;
                        // Reclaim retained decks on the terminal transition, same as
                        // `complete_tournament` — an abandoned event hosts nothing
                        // more, so its decks must stop charging this event's deck
                        // budget and the complete-snapshot bound.
                        meta.release_retained_decks();
                        // The transition is itself a state change, so it bumps
                        // `last_activity_at` — which is what starts the 30-day
                        // retention clock from the moment of abandonment.
                        meta.last_activity_at = now;
                        events.push(TournamentExpiryEvent::Abandoned(code.clone()));
                    }
                }
                TournamentStatus::Completed | TournamentStatus::Abandoned => {
                    if idle > TERMINAL_RETENTION_SECS {
                        events.push(TournamentExpiryEvent::Deleted(code.clone()));
                        return false;
                    }
                }
            }
            true
        });
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Deterministic `BrokerEnv` for tests. `now_ms` is settable; tokens and
    /// codes are monotonic counters so assertions are stable. Same shape as
    /// `lobby.rs`'s and `broker.rs`'s own test fakes — this crate re-declares
    /// it per test module rather than sharing one.
    struct FakeEnv {
        now: Cell<u64>,
        token_counter: Cell<u64>,
        code_counter: Cell<u64>,
    }

    impl FakeEnv {
        fn new() -> Self {
            Self {
                now: Cell::new(1_000_000),
                token_counter: Cell::new(0),
                code_counter: Cell::new(0),
            }
        }
        fn set_now_ms(&self, ms: u64) {
            self.now.set(ms);
        }
        fn advance_secs(&self, secs: u64) {
            self.now.set(self.now.get() + secs * 1000);
        }
    }

    impl BrokerEnv for FakeEnv {
        fn now_ms(&self) -> u64 {
            self.now.get()
        }
        fn new_token(&self) -> String {
            let n = self.token_counter.get();
            self.token_counter.set(n + 1);
            format!("token-{n}")
        }
        fn new_game_code(&self) -> String {
            let n = self.code_counter.get();
            self.code_counter.set(n + 1);
            format!("CODE{n:02}")
        }
    }

    // -- helpers ------------------------------------------------------------

    /// Expiry for hand-built credential fixtures: far enough out that no test
    /// clock in this module reaches it, so a fixture cannot expire by accident
    /// and turn an unrelated assertion into a confusing authorization failure.
    /// Tests that are ABOUT expiry build their own credential with a chosen
    /// instant instead.
    const FIXTURE_EXPIRY_MS: u64 = u64::MAX;

    fn arity(n: u8) -> MatchArity {
        MatchArity::new(n).expect("test arity must be valid")
    }

    fn key(i: usize) -> String {
        format!("p{i:02}")
    }

    fn create(
        mgr: &mut TournamentManager,
        code: &str,
        a: MatchArity,
        bracket: BracketShape,
        env: &FakeEnv,
    ) {
        mgr.create_tournament(
            code,
            CreateTournamentRequest {
                name: "Test Event".to_string(),
                arity: a,
                scoring: ScoringPolicy::default_for_arity(a),
                bracket,
                total_rounds: None,
                plus_rounds: None,
                format: None,
                match_type: None,
            },
            env,
        )
        .expect("create_tournament");
    }

    fn join_n(mgr: &mut TournamentManager, code: &str, n: usize, env: &FakeEnv) {
        for i in 0..n {
            mgr.join_tournament(code, &key(i), &format!("Player {i}"), env)
                .expect("join_tournament");
        }
    }

    /// Builds a Swiss tournament of `n` players at `a` seats per pairing.
    fn swiss(n: usize, a: u8, env: &FakeEnv) -> TournamentManager {
        let mut mgr = TournamentManager::new();
        create(&mut mgr, "T", arity(a), BracketShape::Swiss, env);
        join_n(&mut mgr, "T", n, env);
        mgr
    }

    /// A Swiss tournament of `n` players at `a` seats per pairing whose
    /// organizer set an explicit round-count override, so `total_rounds()`
    /// resolves through [`TournamentMeta::total_rounds_override`] instead of
    /// [`default_total_rounds`].
    fn swiss_capped(n: usize, a: u8, total_rounds: u32, env: &FakeEnv) -> TournamentManager {
        let mut mgr = TournamentManager::new();
        let a = arity(a);
        mgr.create_tournament(
            "T",
            CreateTournamentRequest {
                name: "Test Event".to_string(),
                arity: a,
                scoring: ScoringPolicy::default_for_arity(a),
                bracket: BracketShape::Swiss,
                total_rounds: Some(total_rounds),
                plus_rounds: None,
                format: None,
                match_type: None,
            },
            env,
        )
        .expect("create_tournament");
        join_n(&mut mgr, "T", n, env);
        mgr
    }

    /// Pod sizes generated for `round`, largest first.
    fn round_sizes(mgr: &TournamentManager, code: &str, round: u32) -> Vec<usize> {
        let mut sizes: Vec<usize> = mgr
            .get(code)
            .expect("tournament")
            .pairings
            .iter()
            .filter(|p| p.round == round)
            .map(|p| p.players.len())
            .collect();
        sizes.sort_unstable_by(|a, b| b.cmp(a));
        sizes
    }

    /// Reports a decisive win for the first seat of every pending pairing.
    fn report_all_pending(mgr: &mut TournamentManager, code: &str, env: &FakeEnv) {
        let meta = mgr.get(code).expect("tournament");
        let head_to_head = meta.arity == MatchArity::HEAD_TO_HEAD;
        let pending: Vec<(PairingId, Vec<String>)> = meta
            .pairings
            .iter()
            .filter(|p| p.outcome.is_none())
            .map(|p| (p.id, p.players.clone()))
            .collect();
        for (id, players) in pending {
            let mut game_wins = HashMap::new();
            if head_to_head {
                game_wins.insert(players[0].clone(), 2u8);
                game_wins.insert(players[1].clone(), 0u8);
            }
            mgr.report_result(
                code,
                id,
                PodOutcome::Decisive {
                    winner: players[0].clone(),
                    game_wins,
                },
                env,
            )
            .expect("report_result");
        }
    }

    /// Fails if any two players are seated together twice across the whole
    /// pairing history.
    fn assert_no_rematches(meta: &TournamentMeta, context: &str) {
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for pairing in &meta.pairings {
            for (i, left) in pairing.players.iter().enumerate() {
                for right in pairing.players.iter().skip(i + 1) {
                    let mut pair = [left.clone(), right.clone()];
                    pair.sort();
                    assert!(
                        seen.insert((pair[0].clone(), pair[1].clone())),
                        "{context}: rematch {pair:?} in round {}",
                        pairing.round
                    );
                }
            }
        }
    }

    fn standing_of<'a>(rows: &'a [TournamentStanding], player_key: &str) -> &'a TournamentStanding {
        rows.iter()
            .find(|row| row.player_key == player_key)
            .expect("standing row")
    }

    fn head_to_head_pairing(a: &str, b: &str) -> TournamentPairing {
        TournamentPairing {
            id: 0,
            round: 1,
            players: vec![a.to_string(), b.to_string()],
            outcome: None,
        }
    }

    fn undropped(keys: &[&str]) -> Vec<TournamentPlayer> {
        keys.iter()
            .map(|k| TournamentPlayer {
                player_key: (*k).to_string(),
                player_token: TournamentCredential::from_parts(
                    format!("token-{k}"),
                    FIXTURE_EXPIRY_MS,
                ),
                display_name: (*k).to_string(),
                dropped: false,
                deck: None,
            })
            .collect()
    }

    fn bo3(a: &str, wa: u8, b: &str, wb: u8) -> HashMap<String, u8> {
        HashMap::from([(a.to_string(), wa), (b.to_string(), wb)])
    }

    // -- unit 1: MatchArity -------------------------------------------------

    #[test]
    fn match_arity_rejects_zero_one_and_above_128() {
        assert!(MatchArity::new(0).is_err());
        assert!(MatchArity::new(1).is_err());
        assert!(MatchArity::new(129).is_err());
        assert!(MatchArity::new(255).is_err());

        assert_eq!(MatchArity::new(2).expect("arity 2").get(), 2);
        assert_eq!(MatchArity::new(128).expect("arity 128").get(), 128);
        assert_eq!(MatchArity::HEAD_TO_HEAD.get(), 2);
        assert_eq!(MatchArity::COMMANDER_POD.get(), 4);

        // Wire deserialization routes through the same constructor.
        assert!(serde_json::from_str::<MatchArity>("0").is_err());
        assert!(serde_json::from_str::<MatchArity>("1").is_err());
        assert!(serde_json::from_str::<MatchArity>("129").is_err());
        assert_eq!(
            serde_json::from_str::<MatchArity>("4").expect("wire arity 4"),
            MatchArity::COMMANDER_POD
        );
        assert_eq!(
            serde_json::to_string(&MatchArity::COMMANDER_POD).expect("serialize arity"),
            "4"
        );
    }

    // -- unit 2: ScoringPolicy ----------------------------------------------

    #[test]
    fn default_for_arity_at_arity_128_is_255_not_panic() {
        let policy = ScoringPolicy::default_for_arity(arity(128));
        assert_eq!(policy.win_points(), 255);
        assert_eq!(policy.draw_points(), 1);
        assert_eq!(policy.loss_points(), 0);

        // MTR 2.1 falls straight out of the MSTR 2n-1 formula at arity 2.
        let head_to_head = ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD);
        assert_eq!(
            (
                head_to_head.win_points(),
                head_to_head.draw_points(),
                head_to_head.loss_points()
            ),
            (3, 1, 0)
        );
        assert_eq!(
            ScoringPolicy::default_for_arity(MatchArity::COMMANDER_POD).win_points(),
            7
        );
        assert_eq!(ScoringPolicy::default(), head_to_head);
    }

    #[test]
    fn scoring_policy_rejects_zero_win_points() {
        assert!(ScoringPolicy::new(0, 1, 0).is_err());
        // No ordering is imposed on the three values.
        assert!(ScoringPolicy::new(3, 1, 0).is_ok());
        assert!(ScoringPolicy::new(3, 0, 0).is_ok());
        assert!(ScoringPolicy::new(1, 5, 9).is_ok());

        assert!(serde_json::from_str::<ScoringPolicy>(
            r#"{"win_points":0,"draw_points":1,"loss_points":0}"#
        )
        .is_err());
        let parsed: ScoringPolicy =
            serde_json::from_str(r#"{"win_points":5,"draw_points":1,"loss_points":0}"#)
                .expect("valid wire policy");
        assert_eq!(parsed.win_points(), 5);
        assert_eq!(
            serde_json::to_string(&parsed).expect("serialize policy"),
            r#"{"win_points":5,"draw_points":1,"loss_points":0}"#
        );
    }

    // -- unit 4: derived pairing-history queries ----------------------------

    #[test]
    fn derived_queries_from_multi_round_history() {
        let pairings = vec![
            TournamentPairing {
                id: 0,
                round: 1,
                players: vec!["a".into(), "b".into(), "c".into(), "d".into()],
                outcome: Some(PairingOutcome::Reported(PodOutcome::Draw)),
            },
            TournamentPairing {
                id: 1,
                round: 1,
                players: vec!["e".into()],
                outcome: Some(PairingOutcome::Bye),
            },
            TournamentPairing {
                id: 2,
                round: 2,
                players: vec!["a".into(), "e".into(), "f".into()],
                outcome: None,
            },
        ];
        let pod = MatchArity::COMMANDER_POD;

        assert!(had_bye("e", &pairings));
        assert!(!had_bye("a", &pairings));
        // A short pod is not a bye: everyone seated had real opponents.
        assert!(had_short_pod("a", pod, &pairings));
        assert!(had_short_pod("f", pod, &pairings));
        assert!(!had_short_pod("b", pod, &pairings));
        // At head-to-head an `arity - 1` pairing is a bye, never a short pod.
        assert!(!had_short_pod("e", MatchArity::HEAD_TO_HEAD, &pairings));

        assert_eq!(
            prior_opponents("a", &pairings),
            HashSet::from([
                "b".to_string(),
                "c".to_string(),
                "d".to_string(),
                "e".to_string(),
                "f".to_string()
            ])
        );
        // A bye contributes no opponents.
        assert_eq!(
            prior_opponents("e", &pairings),
            HashSet::from(["a".to_string(), "f".to_string()])
        );
        assert!(prior_opponents("zz", &pairings).is_empty());
    }

    // -- unit 5: construction ------------------------------------------------

    #[test]
    fn construction_round_trips_every_field() {
        let env = FakeEnv::new();
        env.set_now_ms(5_000_000);
        let mut mgr = TournamentManager::new();
        assert!(mgr.is_empty());

        let scoring = ScoringPolicy::new(5, 1, 0).expect("policy");
        let token = mgr
            .create_tournament(
                "ABCD",
                CreateTournamentRequest {
                    name: "Friday Pods".to_string(),
                    arity: MatchArity::COMMANDER_POD,
                    scoring,
                    bracket: BracketShape::Swiss,
                    total_rounds: Some(4),
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");

        let meta = mgr.get("ABCD").expect("tournament");
        assert_eq!(meta.code, "ABCD");
        assert_eq!(meta.name, "Friday Pods");
        // The stored credential accepts exactly the secret handed back, and
        // does so through the accessor that is the only way to ask.
        assert!(meta.organizer_token.accepts(&token.secret, env.now_ms()));
        assert_eq!(
            token.expires_at_ms,
            env.now_ms() + TOURNAMENT_CREDENTIAL_TTL_MS
        );
        assert_eq!(meta.arity, MatchArity::COMMANDER_POD);
        assert_eq!(meta.scoring, scoring);
        assert_eq!(meta.bracket, BracketShape::Swiss);
        assert_eq!(meta.total_rounds_override, Some(4));
        assert_eq!(meta.total_rounds(), 4);
        assert_eq!(meta.current_round, 0);
        assert_eq!(meta.status, TournamentStatus::Registration);
        assert!(meta.players.is_empty());
        assert!(meta.pairings.is_empty());
        assert_eq!(meta.created_at, 5000);
        assert_eq!(meta.last_activity_at, 5000);
        assert_eq!(mgr.len(), 1);

        // A duplicate code never silently replaces a tournament's history.
        assert!(mgr
            .create_tournament(
                "ABCD",
                CreateTournamentRequest {
                    name: "Clash".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default(),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .is_err());

        let player_token = mgr
            .join_tournament("ABCD", "p00", "Ada", &env)
            .expect("join");
        let player = mgr.get("ABCD").expect("t").player("p00").expect("player");
        assert!(player
            .player_token
            .accepts(&player_token.secret, env.now_ms()));
        assert_eq!(
            player_token.expires_at_ms,
            env.now_ms() + TOURNAMENT_CREDENTIAL_TTL_MS
        );
        assert_eq!(player.display_name, "Ada");
        assert!(!player.dropped);
        assert!(mgr
            .join_tournament("ABCD", "p00", "Ada Again", &env)
            .is_err());
    }

    #[test]
    fn single_elimination_rejects_non_head_to_head_arity() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        for seats in [3u8, 4, 6, 128] {
            let request = CreateTournamentRequest {
                name: "Pod SE".to_string(),
                arity: arity(seats),
                scoring: ScoringPolicy::default_for_arity(arity(seats)),
                bracket: BracketShape::SingleElimination,
                total_rounds: None,
                plus_rounds: None,
                format: None,
                match_type: None,
            };
            assert!(
                mgr.create_tournament(&format!("SE{seats}"), request, &env)
                    .is_err(),
                "single elimination must be rejected at arity {seats}"
            );
        }
        // The two accepted siblings.
        assert!(mgr
            .create_tournament(
                "SE2",
                CreateTournamentRequest {
                    name: "1v1 SE".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default(),
                    bracket: BracketShape::SingleElimination,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .is_ok());
        assert!(mgr
            .create_tournament(
                "SW4",
                CreateTournamentRequest {
                    name: "Pod Swiss".to_string(),
                    arity: MatchArity::COMMANDER_POD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::COMMANDER_POD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .is_ok());
    }

    #[test]
    fn default_total_rounds_uses_the_arity_selected_table() {
        // MTR Appendix E's published rows.
        for (players, rounds) in [(4, 3), (8, 3), (9, 4), (16, 4), (17, 5), (32, 5), (64, 6)] {
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, players),
                rounds,
                "head-to-head default for {players} players"
            );
        }
        // MSTR's own, genuinely different table.
        for (players, rounds) in [(4, 2), (16, 2), (17, 3), (25, 4), (33, 5), (64, 5)] {
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::COMMANDER_POD, players),
                rounds,
                "pod default for {players} players"
            );
        }
        // The override wins, and is what a `None` falls back from.
        let env = FakeEnv::new();
        let mut mgr = swiss(9, 2, &env);
        assert_eq!(mgr.get("T").expect("t").total_rounds(), 4);
        mgr.meta_mut("T").expect("t").total_rounds_override = Some(11);
        assert_eq!(mgr.get("T").expect("t").total_rounds(), 11);
    }

    /// The head-to-head Swiss default is the doubling rule "smallest `r` with
    /// `2^r >= players`" the whole way up: no plateau, no off-power-of-two row
    /// boundary. Both sides of every boundary are pinned, because the counts
    /// above 128 players are exactly where a mis-transcribed chart would land
    /// a fabricated cap or an invented row.
    #[test]
    fn default_total_rounds_follows_the_doubling_rule_without_plateau() {
        for (players, rounds) in [
            (16, 4),
            (17, 5),
            (32, 5),
            (33, 6),
            (64, 6),
            (65, 7),
            (128, 7),
            (129, 8),
            (256, 8),
            (257, 9),
            (512, 9),
            (513, 10),
            (1024, 10),
            // Still climbing: a cap or plateau at 10 rounds fails here.
            (1025, 11),
        ] {
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, players),
                rounds,
                "head-to-head Swiss default for {players} players"
            );
        }

        // Unbounded and monotonic: every doubling adds exactly one round, as
        // far as a `u32` field can go. Nothing plateaus, and no row boundary
        // sits anywhere but a power of two.
        for r in 4..32u32 {
            let full = 1u32 << r;
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, full),
                r,
                "exactly 2^{r} players"
            );
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, full + 1),
                r + 1,
                "one player past 2^{r}"
            );
        }

        // Above the 3-round floor the Swiss table and the single-elimination
        // bracket depth are the same `ceil(log2(field))` arithmetic — the doc
        // comment's internal-consistency claim, asserted here rather than left
        // to prose.
        for players in [9u32, 16, 17, 100, 1025] {
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, players),
                default_total_rounds(
                    BracketShape::SingleElimination,
                    MatchArity::HEAD_TO_HEAD,
                    players
                ),
                "doubling rule and bracket depth agree for {players} players"
            );
        }
    }

    /// A single-elimination event's round count is its bracket depth, not the
    /// Swiss recommendation table: the same field size answers differently
    /// under the two bracket shapes, and the small brackets the Swiss table
    /// floors at 3 are decided in 1 or 2.
    #[test]
    fn default_total_rounds_uses_bracket_depth_for_single_elimination() {
        for (players, depth) in [(2, 1), (3, 2), (4, 2), (5, 3), (6, 3), (7, 3), (8, 3)] {
            assert_eq!(
                default_total_rounds(
                    BracketShape::SingleElimination,
                    MatchArity::HEAD_TO_HEAD,
                    players
                ),
                depth,
                "single-elimination depth for {players} players"
            );
            // The same field under Swiss still gets Appendix E's floor of 3 —
            // proof the bracket arm is what moved, not the table.
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, players),
                3,
                "Swiss default is unchanged for {players} players"
            );
        }
        // A field too small to seat a bracket reports no rounds rather than a
        // fabricated floor, matching `build_single_elimination_round`'s own
        // refusal below `SINGLE_ELIMINATION_MIN_PLAYERS`.
        for players in [0, 1] {
            assert_eq!(
                default_total_rounds(
                    BracketShape::SingleElimination,
                    MatchArity::HEAD_TO_HEAD,
                    players
                ),
                0,
                "no bracket to run for {players} players"
            );
        }

        // End to end through a real tournament: the accessor reads
        // `self.bracket`, so a 2-player final is one round and a 3- or
        // 4-player bracket is two.
        let env = FakeEnv::new();
        for (players, depth) in [(2, 1), (3, 2), (4, 2)] {
            let mut mgr = TournamentManager::new();
            create(
                &mut mgr,
                "SE",
                MatchArity::HEAD_TO_HEAD,
                BracketShape::SingleElimination,
                &env,
            );
            join_n(&mut mgr, "SE", players, &env);
            assert_eq!(
                mgr.get("SE").expect("t").total_rounds(),
                depth,
                "{players}-player single-elimination bracket"
            );
            // The override still wins over the bracket-derived depth.
            mgr.meta_mut("SE").expect("t").total_rounds_override = Some(7);
            assert_eq!(mgr.get("SE").expect("t").total_rounds(), 7);
        }
    }

    // -- unit 6: pairing ------------------------------------------------------

    #[test]
    fn partition_9_players_is_3_3_3() {
        let env = FakeEnv::new();
        let mut mgr = swiss(9, 4, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        assert_eq!(round_sizes(&mgr, "T", 1), vec![3, 3, 3]);
        // No bye is issued when a short-pod-only partition exists.
        assert!(mgr
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .all(|p| p.outcome.is_none()));
    }

    #[test]
    fn partition_10_players_is_4_3_3() {
        let env = FakeEnv::new();
        let mut mgr = swiss(10, 4, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        assert_eq!(round_sizes(&mgr, "T", 1), vec![4, 3, 3]);

        // Sibling: an evenly-divisible field needs no short pod at all.
        let mut even = swiss(8, 4, &env);
        even.generate_pairings("T", &env).expect("round 1");
        assert_eq!(round_sizes(&even, "T", 1), vec![4, 4]);
    }

    #[test]
    fn partition_generalizes_across_arities_2_3_4_6() {
        // Nothing here is hardcoded to 4 seats.
        let cases: [(usize, u8, Vec<usize>); 8] = [
            (7, 2, vec![2, 2, 2, 1]),
            (8, 2, vec![2, 2, 2, 2]),
            (4, 3, vec![2, 2]),
            (5, 3, vec![3, 2]),
            (7, 3, vec![3, 2, 2]),
            (9, 4, vec![3, 3, 3]),
            (12, 6, vec![6, 6]),
            // At arity 6 there is no {5,6} partition of 9, so the minimum
            // number of byes (3) is issued alongside the one full pod.
            (9, 6, vec![6, 1, 1, 1]),
        ];
        for (players, seats, expected) in cases {
            let env = FakeEnv::new();
            let mut mgr = swiss(players, seats, &env);
            mgr.generate_pairings("T", &env).expect("round 1");
            assert_eq!(
                round_sizes(&mgr, "T", 1),
                expected,
                "{players} players at arity {seats}"
            );
        }
    }

    #[test]
    fn degenerate_counts_n0_n1_n2_n5() {
        let env = FakeEnv::new();
        for (players, expected) in [
            (0usize, Vec::new()),
            (1, vec![1]),
            // The one accepted multiple-bye exception: no pod of 3 or 4 can
            // form from two players.
            (2, vec![1, 1]),
            // A valid 4-pod IS available here, so only one bye is issued.
            (5, vec![4, 1]),
            // Sibling: 6 is not degenerate and must not take the bye path.
            (6, vec![3, 3]),
        ] {
            let mut mgr = swiss(players, 4, &env);
            mgr.generate_pairings("T", &env).expect("round 1");
            assert_eq!(
                round_sizes(&mgr, "T", 1),
                expected,
                "{players} active players at arity 4"
            );
            // Every one-player pairing is resolved as a bye at generation.
            for pairing in &mgr.get("T").expect("t").pairings {
                if pairing.players.len() == 1 {
                    assert_eq!(pairing.outcome, Some(PairingOutcome::Bye));
                }
            }
        }
    }

    #[test]
    fn drop_reduced_field_pairs_identically_to_starting_at_that_count() {
        let env = FakeEnv::new();
        // 6 players, one drops mid-event, leaving 5 for the next round.
        let mut shrunk = swiss(6, 4, &env);
        shrunk.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut shrunk, "T", &env);
        shrunk.drop_player("T", &key(5), &env).expect("drop");
        shrunk.generate_pairings("T", &env).expect("round 2");
        assert_eq!(round_sizes(&shrunk, "T", 2), vec![4, 1]);

        // Starting a round at 5 resolves the same way — drops are not a
        // separate code path.
        let mut fresh = swiss(5, 4, &env);
        fresh.generate_pairings("T", &env).expect("round 1");
        assert_eq!(round_sizes(&fresh, "T", 1), vec![4, 1]);
    }

    #[test]
    fn swiss_pairing_avoids_rematch_5_7_9_players() {
        for players in [5usize, 7, 9] {
            let env = FakeEnv::new();
            let mut mgr = swiss(players, 2, &env);
            for round in 1..=3 {
                mgr.generate_pairings("T", &env)
                    .unwrap_or_else(|e| panic!("{players} players, round {round}: {e}"));
                assert_no_rematches(
                    mgr.get("T").expect("t"),
                    &format!("{players}-player odd bracket"),
                );
                report_all_pending(&mut mgr, "T", &env);
            }
            // Byes spread rather than repeating on one player.
            let meta = mgr.get("T").expect("t");
            for player in &meta.players {
                let byes = meta
                    .pairings
                    .iter()
                    .filter(|p| p.players.len() == 1 && p.players[0] == player.player_key)
                    .count();
                assert!(
                    byes <= 1,
                    "{players} players: {} took {byes} byes",
                    player.player_key
                );
            }
        }
    }

    #[test]
    fn swap_repair_fixes_a_rematch_the_greedy_pass_cannot_avoid() {
        // Standings order a..f. Only e and f have met. A greedy top-to-bottom
        // pass pairs [a,b], [c,d], [e,f] — and the rematch lands in the LAST
        // pod, so only a swap against a pod ABOVE can repair it.
        let order: Vec<String> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|k| (*k).to_string())
            .collect();
        let history = vec![TournamentPairing {
            id: 0,
            round: 1,
            players: vec!["e".into(), "f".into()],
            outcome: Some(PairingOutcome::Reported(PodOutcome::Draw)),
        }];

        let round = build_swiss_round(&order, MatchArity::HEAD_TO_HEAD, &history, 2, 1);
        assert_eq!(round.len(), 3);
        for pairing in &round {
            assert_eq!(pairing.players.len(), 2);
            assert!(
                !(pairing.players.iter().any(|i: &String| i == "e")
                    && pairing.players.iter().any(|i: &String| i == "f")),
                "swap repair must break the e/f rematch, got {:?}",
                pairing.players
            );
        }
        // Ids continue the tournament's monotonic counter.
        assert_eq!(
            round.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn short_pod_fairness_prefers_players_who_have_not_been_shorted() {
        let env = FakeEnv::new();
        let mut mgr = swiss(9, 4, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let round_one_short: HashSet<String> = mgr
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .filter(|p| p.round == 1 && p.players.len() == 3)
            .flat_map(|p| p.players.clone())
            .collect();
        // 9 players at arity 4 shorts everyone, so round 2 cannot improve on
        // it; 10 players shorts only six, and the round-2 short pods must
        // prefer the four who were not shorted.
        assert_eq!(round_one_short.len(), 9);

        let mut ten = swiss(10, 4, &env);
        ten.generate_pairings("T", &env).expect("round 1");
        let shorted: HashSet<String> = ten
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .filter(|p| p.players.len() == 3)
            .flat_map(|p| p.players.clone())
            .collect();
        assert_eq!(shorted.len(), 6);
        let full_seat = ten
            .get("T")
            .expect("t")
            .players
            .iter()
            .map(|p| p.player_key.clone())
            .find(|k| !shorted.contains(k))
            .expect("someone sat in the full pod");
        assert!(!had_short_pod(
            &full_seat,
            MatchArity::COMMANDER_POD,
            &ten.get("T").expect("t").pairings
        ));
    }

    /// The write path's own guards, exercised through `report_result` rather
    /// than through `validate_match_result` alone: a server-assigned outcome
    /// is permanent, a dropped player cannot be credited a win by an actual
    /// report, and a terminal tournament accepts no reports at all.
    #[test]
    fn report_result_rejects_server_assigned_dropped_and_terminal_writes() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 4, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;

        // A dropped player reported as the winner is rejected on the real
        // write path, not merely by the pure validator.
        mgr.drop_player("T", &key(0), &env).expect("drop");
        assert!(mgr
            .report_result(
                "T",
                id,
                PodOutcome::Decisive {
                    winner: key(0),
                    game_wins: HashMap::new(),
                },
                &env,
            )
            .is_err());
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            None
        );
        assert!(mgr
            .report_result("T", 9_999, PodOutcome::Draw, &env)
            .is_err());

        // A forfeit is server-assigned and permanent: a later report cannot
        // overwrite it.
        mgr.drop_player("T", &key(1), &env).expect("drop");
        mgr.drop_player("T", &key(2), &env).expect("drop");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            Some(PairingOutcome::Forfeit { winner: key(3) })
        );
        assert!(mgr
            .report_result(
                "T",
                id,
                PodOutcome::Decisive {
                    winner: key(3),
                    game_wins: HashMap::new(),
                },
                &env,
            )
            .is_err());
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            Some(PairingOutcome::Forfeit { winner: key(3) })
        );

        // A terminal tournament accepts nothing further.
        mgr.complete_tournament("T", &env).expect("complete");
        assert!(mgr.report_result("T", id, PodOutcome::Draw, &env).is_err());
        assert!(mgr.complete_tournament("T", &env).is_err());
        assert!(mgr.join_tournament("T", "late", "Late", &env).is_err());
        // A draw and a pending pairing both report no winner.
        assert_eq!(
            TournamentPairing {
                id: 0,
                round: 1,
                players: vec!["a".into(), "b".into()],
                outcome: Some(PairingOutcome::Reported(PodOutcome::Draw)),
            }
            .winner(),
            None
        );
        assert_eq!(head_to_head_pairing("a", "b").winner(), None);
    }

    // -- unit 6b: hosted-match core ------------------------------------------

    /// `report_gate` is `Hosted` for a pairing carrying hosting authority and
    /// `Open` otherwise — viewer-independent, so the wire value a client reads
    /// and the write-path refusal cannot disagree. A hosted pairing that has
    /// already been (server-)reported stays `Hosted`, so a client can never
    /// report or overwrite it.
    #[test]
    fn report_gate_returns_hosted_for_a_hosted_pairing() {
        let mut meta = meta_in(TournamentStatus::InProgress);
        let pairing = meta.pairings[0].clone();
        assert_eq!(meta.report_gate(&pairing), ReportGate::Open);

        meta.hosted
            .insert(pairing.id, HostedMatch { generation: 1 });
        assert_eq!(meta.report_gate(&pairing), ReportGate::Hosted);

        let mut reported = pairing.clone();
        reported.outcome = Some(PairingOutcome::Reported(PodOutcome::Draw));
        assert_eq!(meta.report_gate(&reported), ReportGate::Hosted);
    }

    /// Only an unresolved hosted pairing of a running event is live. After
    /// both round-one opponents drop, their forfeited hosted pairings stop
    /// being live, and each survivor's live pairing is the round-two one.
    #[test]
    fn live_hosted_pairing_is_the_unresolved_hosted_pairing_only() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        let round_one = mgr.generate_pairings("T", &env).expect("round 1");
        for id in &round_one {
            mgr.begin_hosting("T", *id, &env).expect("host round 1");
        }
        let meta = mgr.get("T").expect("t");
        let survivors: Vec<String> = round_one
            .iter()
            .map(|id| meta.pairing(*id).expect("p").players[0].clone())
            .collect();
        let dropped: Vec<String> = round_one
            .iter()
            .map(|id| meta.pairing(*id).expect("p").players[1].clone())
            .collect();
        for (survivor, id) in survivors.iter().zip(&round_one) {
            assert_eq!(meta.live_hosted_pairing(survivor).map(|p| p.id), Some(*id));
        }

        for key in &dropped {
            mgr.drop_player("T", key, &env).expect("drop");
        }
        let meta = mgr.get("T").expect("t");
        for id in &round_one {
            let pairing = meta.pairing(*id).expect("p");
            assert!(matches!(
                pairing.outcome,
                Some(PairingOutcome::Forfeit { .. })
            ));
            assert!(!meta.is_live_hosted(pairing), "a forfeit is settled");
        }
        assert_eq!(meta.live_hosted_pairing(&survivors[0]), None);

        let round_two = mgr.generate_pairings("T", &env).expect("round 2");
        assert_eq!(round_two.len(), 1);
        let meta = mgr.get("T").expect("t");
        assert_eq!(
            meta.live_hosted_pairing(&survivors[0]),
            None,
            "an unhosted pairing is not live"
        );
        mgr.begin_hosting("T", round_two[0], &env)
            .expect("host round 2");
        let meta = mgr.get("T").expect("t");
        for survivor in &survivors {
            assert_eq!(
                meta.live_hosted_pairing(survivor).map(|p| p.id),
                Some(round_two[0])
            );
        }
        for key in &dropped {
            assert_eq!(meta.live_hosted_pairing(key), None);
        }
    }

    /// A terminal event has no live hosted pairing, even one left unresolved.
    #[test]
    fn a_terminal_event_has_no_live_hosted_pairing() {
        let mut meta = meta_in(TournamentStatus::InProgress);
        let pairing = meta.pairings[0].clone();
        meta.hosted
            .insert(pairing.id, HostedMatch { generation: 1 });
        assert!(meta.is_live_hosted(&pairing));
        meta.status = TournamentStatus::Completed;
        assert!(!meta.is_live_hosted(&pairing));
    }

    /// A client `ReportMatchResult` is refused on a hosted pairing (CWE-863:
    /// hiding the report button is not an authorization control); only the
    /// server's `report_result_system` may write it, and a re-report is the
    /// server's own correction.
    #[test]
    fn a_hosted_pairing_refuses_a_client_report_but_the_server_writes() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        assert_eq!(mgr.begin_hosting("T", id, &env).expect("host"), 1);

        let bo3 = || PodOutcome::Decisive {
            winner: key(0),
            game_wins: HashMap::from([(key(0), 2), (key(1), 1)]),
        };
        // Seated-player (client) path: refused, no outcome written.
        assert!(mgr.report_result("T", id, bo3(), &env).is_err());
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            None
        );
        // System (server) path: writes the verified outcome.
        mgr.report_result_system("T", id, bo3(), &env)
            .expect("system report");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            Some(PairingOutcome::Reported(bo3()))
        );
    }

    /// `begin_hosting` returns a monotonic generation that bumps on re-host and
    /// never resets — the marker is durable provenance, so a stale terminal from
    /// an earlier game can never match a later host's generation.
    #[test]
    fn begin_hosting_generation_is_monotonic_and_durable() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;

        assert_eq!(mgr.hosting_generation("T", id), None);
        assert_eq!(mgr.begin_hosting("T", id, &env).expect("host"), 1);
        assert_eq!(mgr.hosting_generation("T", id), Some(1));
        assert_eq!(mgr.begin_hosting("T", id, &env).expect("rehost"), 2);
        assert_eq!(mgr.begin_hosting("T", id, &env).expect("rehost"), 3);
        assert_eq!(mgr.hosting_generation("T", id), Some(3));
    }

    /// A pairing's first table is event activity; a re-host is not, so tables
    /// entrants never finish cannot keep an idle event from being abandoned.
    #[test]
    fn only_a_first_host_is_event_activity() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;

        env.advance_secs(60);
        mgr.begin_hosting("T", id, &env).expect("host");
        let hosted = mgr.get("T").expect("t").last_activity_at;
        assert_eq!(hosted, env.now_ms() / 1000);

        env.advance_secs(60);
        mgr.begin_hosting("T", id, &env).expect("rehost");
        assert_eq!(mgr.get("T").expect("t").last_activity_at, hosted);
    }

    /// An entrant at a hosted pairing's table restarts a running event's
    /// inactivity clock; an unhosted pairing or a finished event does not.
    #[test]
    fn play_at_a_hosted_table_is_event_activity() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        let before = mgr.get("T").expect("t").last_activity_at;

        env.advance_secs(60);
        assert!(!mgr.note_hosted_play("T", id, &env), "not hosted");
        assert!(!mgr.note_hosted_play("U", id, &env), "no such event");
        assert_eq!(mgr.get("T").expect("t").last_activity_at, before);

        mgr.begin_hosting("T", id, &env).expect("host");
        env.advance_secs(60);
        assert!(mgr.note_hosted_play("T", id, &env));
        assert_eq!(
            mgr.get("T").expect("t").last_activity_at,
            env.now_ms() / 1000
        );

        env.advance_secs(IN_PROGRESS_ABANDON_SECS + 1);
        mgr.check_expired(&env);
        let abandoned = mgr.get("T").expect("t").last_activity_at;
        env.advance_secs(60);
        assert!(!mgr.note_hosted_play("T", id, &env), "a finished event");
        assert_eq!(mgr.get("T").expect("t").last_activity_at, abandoned);
    }

    /// An entrant still at the table of a pairing their opponent's drop
    /// settled is not play: the running event keeps the drop's activity time.
    #[test]
    fn play_at_a_settled_pairings_table_is_not_event_activity() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        let round_one = mgr.generate_pairings("T", &env).expect("round 1");
        let (settled, open) = (round_one[0], round_one[1]);
        for id in [settled, open] {
            mgr.begin_hosting("T", id, &env).expect("host");
        }
        let meta = mgr.get("T").expect("t");
        let dropped = meta.pairing(settled).expect("p").players[1].clone();
        mgr.drop_player("T", &dropped, &env).expect("drop");
        let at_drop = mgr.get("T").expect("t").last_activity_at;

        env.advance_secs(60);
        assert!(!mgr.note_hosted_play("T", settled, &env));
        assert_eq!(mgr.get("T").expect("t").last_activity_at, at_drop);
        assert!(mgr.note_hosted_play("T", open, &env), "the other pairing");
    }

    /// Server provenance is permanent: once a hosted pairing has a server-written
    /// result, a client report still cannot overwrite it — the marker is not
    /// torn down, so `report_gate` stays `Hosted`. (HIGH regression: a teardown
    /// that reverted the gate to `Open` would let a seated player replace the
    /// server result.)
    #[test]
    fn a_server_reported_hosted_pairing_stays_locked_against_clients() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        mgr.begin_hosting("T", id, &env).expect("host");

        let server = PodOutcome::Decisive {
            winner: key(0),
            game_wins: HashMap::from([(key(0), 2), (key(1), 1)]),
        };
        mgr.report_result_system("T", id, server.clone(), &env)
            .expect("system report");
        let meta = mgr.get("T").expect("t");
        assert_eq!(
            meta.report_gate(meta.pairing(id).expect("p")),
            ReportGate::Hosted
        );

        // A seated player cannot overwrite the server's verified result.
        let forged = PodOutcome::Decisive {
            winner: key(1),
            game_wins: HashMap::from([(key(1), 2), (key(0), 0)]),
        };
        assert!(mgr.report_result("T", id, forged, &env).is_err());
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            Some(PairingOutcome::Reported(server))
        );
    }

    /// A `System` report is admitted ONLY on a hosted pairing: reporting to an
    /// unhosted (manual) pairing through the server path is rejected, so a
    /// mistaken future handoff cannot write a manual result.
    #[test]
    fn report_result_system_rejects_an_unhosted_pairing() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        // Not hosted → the server path is refused.
        assert!(mgr
            .report_result_system("T", id, PodOutcome::Draw, &env)
            .is_err());
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            None
        );
    }

    /// `begin_hosting` reuses `report_gate`: a forfeited pairing and a terminal
    /// tournament are both refused (the latter would otherwise bump
    /// `last_activity_at` and extend a finished event's retention).
    #[test]
    fn begin_hosting_refuses_forfeit_and_terminal_pairings() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;

        // Drop one seat → the pairing auto-settles as a forfeit → not hostable.
        mgr.drop_player("T", &key(0), &env).expect("drop");
        assert!(mgr.begin_hosting("T", id, &env).is_err());

        // A terminal tournament refuses hosting, and does not touch retention.
        let mut done = swiss(2, 2, &env);
        done.generate_pairings("T", &env).expect("round 1");
        let done_id = done.get("T").expect("t").pairings[0].id;
        done.report_result(
            "T",
            done_id,
            PodOutcome::Decisive {
                winner: key(0),
                game_wins: HashMap::from([(key(0), 2), (key(1), 1)]),
            },
            &env,
        )
        .expect("report round 1");
        done.complete_tournament("T", &env).expect("complete");
        let before = done.get("T").expect("t").last_activity_at;
        assert!(done.begin_hosting("T", done_id, &env).is_err());
        assert_eq!(done.get("T").expect("t").last_activity_at, before);
    }

    /// Hosting admission is scoped to Swiss + head-to-head + Bo3. A pod, a
    /// *Bo1* head-to-head event, a single-elimination bracket, and a bye are all
    /// refused — the Bo1 case closes the gap where "Swiss H2H" alone would still
    /// admit an organizer-selected Bo1.
    #[test]
    fn begin_hosting_refuses_ineligible_pairings() {
        let env = FakeEnv::new();

        // Pod (arity 4) — not head-to-head.
        let mut pods = swiss(4, 4, &env);
        pods.generate_pairings("T", &env).expect("pod round");
        let pod_id = pods.get("T").expect("t").pairings[0].id;
        assert!(pods.begin_hosting("T", pod_id, &env).is_err());

        // Bo1 head-to-head — organizer-selected Bo1, unsupported by the vertical.
        let mut bo1 = TournamentManager::new();
        bo1.create_tournament(
            "B",
            CreateTournamentRequest {
                name: "Bo1".into(),
                arity: arity(2),
                scoring: ScoringPolicy::default_for_arity(arity(2)),
                bracket: BracketShape::Swiss,
                total_rounds: None,
                plus_rounds: None,
                format: None,
                match_type: Some(MatchType::Bo1),
            },
            &env,
        )
        .expect("create bo1");
        join_n(&mut bo1, "B", 2, &env);
        bo1.generate_pairings("B", &env).expect("bo1 round");
        let bo1_id = bo1.get("B").expect("t").pairings[0].id;
        assert!(bo1.begin_hosting("B", bo1_id, &env).is_err());

        // Single-elimination — excluded from the vertical.
        let mut se = TournamentManager::new();
        create(
            &mut se,
            "S",
            arity(2),
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut se, "S", 2, &env);
        se.generate_pairings("S", &env).expect("se round");
        let se_id = se.get("S").expect("t").pairings[0].id;
        assert!(se.begin_hosting("S", se_id, &env).is_err());

        // A bye (one seat) is never hostable; a real 2-seat Swiss/H2H/Bo3
        // pairing is.
        let meta = meta_in(TournamentStatus::InProgress);
        let bye = TournamentPairing {
            id: 7,
            round: 1,
            players: vec!["a".into()],
            outcome: None,
        };
        assert!(!meta.is_hosted_eligible(&bye));
        assert!(meta.is_hosted_eligible(&meta.pairings[0]));
    }

    /// A drawn hosted game (the engine's `winner: None`) is reportable by the
    /// server for Swiss — `PodOutcome::Draw` is legal there.
    #[test]
    fn a_hosted_swiss_draw_is_reportable_by_the_server() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        mgr.begin_hosting("T", id, &env).expect("host");
        mgr.report_result_system("T", id, PodOutcome::Draw, &env)
            .expect("draw");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            Some(PairingOutcome::Reported(PodOutcome::Draw))
        );
    }

    fn deck_of(name: &str) -> DeckData {
        DeckData {
            main_deck: vec![name.to_string(); 40],
            ..Default::default()
        }
    }

    /// A deck with EMPTY name lists carrying `entries` printing annotations, each
    /// at the per-entry string caps (256 B name, 32 B set code, 32 B collector
    /// number). Models the review's witness: individually accepted by the per-deck
    /// printing bound ([`MAX_DECK_PRINTING_ENTRIES`]), but a large *persisted*
    /// contribution the superseded name-list sum charged as zero bytes.
    fn printings_only_deck(entries: usize) -> DeckData {
        use engine::types::card_printing::{
            CardPrinting, DeckPrinting, DeckSection, MAX_DECK_CARD_NAME_LEN,
            MAX_PRINTING_COLLECTOR_NUMBER_LEN, MAX_PRINTING_SET_CODE_LEN,
        };
        DeckData {
            printings: (0..entries)
                .map(|_| DeckPrinting {
                    section: DeckSection::MainDeck,
                    name: "x".repeat(MAX_DECK_CARD_NAME_LEN),
                    count: 1,
                    printing: CardPrinting::owner(
                        "s".repeat(MAX_PRINTING_SET_CODE_LEN),
                        "c".repeat(MAX_PRINTING_COLLECTOR_NUMBER_LEN),
                    ),
                })
                .collect(),
            ..Default::default()
        }
    }

    /// `submit_deck` charges the full *encoded* deck — the `printings` sidecar
    /// included — against the per-event budget, so decks with EMPTY name lists but
    /// a large, individually-accepted printings sidecar still fill the event budget
    /// and the one that would push a single tournament past
    /// [`MAX_EVENT_DECK_ENCODED_BYTES`] is refused; the refusal leaves the slot
    /// unchanged. REVERT-FAIL: charge only the ten name lists (the superseded
    /// `deck_name_bytes`) and every zero-name deck scores zero bytes, the budget
    /// never trips, and the overflowing deck stores instead of erroring.
    #[test]
    fn submit_deck_charges_the_full_encoded_deck_against_the_event_budget() {
        let env = FakeEnv::new();
        // A printings-dominated deck with EMPTY name lists, comfortably under the
        // per-deck cap so each is individually admitted — the witness a name-only
        // accounting would score as zero bytes.
        let heavy = printings_only_deck(120);
        let each = retained_deck_charge(&heavy);
        assert!(
            each > 0
                && each <= MAX_SINGLE_DECK_ENCODED_BYTES
                && heavy.main_deck.is_empty()
                && heavy.sideboard.is_empty(),
            "witness: nonzero encoded, under the per-deck cap, zero name-list bytes (was {each})"
        );
        // The count that fills one event's budget; the next identical deck overflows
        // it — but only because the printings sidecar is charged. Under name-only
        // accounting every deck scores zero and the budget never trips.
        let fill = MAX_EVENT_DECK_ENCODED_BYTES / each;
        assert!(
            fill >= 2,
            "fixture must need more than one deck to fill the event budget"
        );
        let mut mgr = swiss(fill + 1, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        for i in 0..fill {
            mgr.submit_deck("T", &key(i), heavy.clone(), &env)
                .unwrap_or_else(|e| panic!("fill deck {i} fits the event budget: {e}"));
        }
        // The next identical deck trips the per-event budget — proof the encoded
        // printings are summed, not just the name lists.
        let err = mgr
            .submit_deck("T", &key(fill), heavy.clone(), &env)
            .expect_err("the deck past the event budget is refused");
        assert!(err.contains("this event's deck budget"), "{err}");
        // The refusal left that entrant's slot empty — state unchanged.
        let stored = mgr
            .get("T")
            .expect("t")
            .players
            .iter()
            .find(|p| p.player_key == key(fill))
            .and_then(|p| p.deck.clone());
        assert_eq!(stored, None);
    }

    /// `submit_deck` refuses a single deck larger than [`MAX_SINGLE_DECK_ENCODED_BYTES`]
    /// even when the event budget is otherwise empty — so one entrant cannot submit
    /// a deck sized to the whole event budget and deny everyone else. The witness is
    /// over the per-deck cap but under the per-event budget, proving the individual
    /// cap (not the per-event gate) is what fires, and the refusal leaves the slot
    /// unchanged. REVERT-FAIL: drop the per-deck check and this deck stores,
    /// consuming an eighth of its event's budget from one entrant.
    #[test]
    fn submit_deck_refuses_a_single_deck_over_the_per_deck_cap() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        // ~300 maxed printing entries: well over the 64 KiB per-deck cap, well
        // under the 512 KiB per-event budget — so only the individual cap can
        // refuse it (the per-event gate would not fire first).
        let oversized = printings_only_deck(300);
        let charge = retained_deck_charge(&oversized);
        assert!(
            charge > MAX_SINGLE_DECK_ENCODED_BYTES && charge < MAX_EVENT_DECK_ENCODED_BYTES,
            "witness must sit between the per-deck cap and the per-event budget (was {charge})"
        );
        let err = mgr
            .submit_deck("T", &key(0), oversized, &env)
            .expect_err("a deck over the per-deck cap is refused");
        assert!(err.contains("per-deck limit"), "{err}");
        // Slot untouched; a modest deck is still admitted.
        assert!(mgr
            .get("T")
            .expect("t")
            .players
            .iter()
            .find(|p| p.player_key == key(0))
            .and_then(|p| p.deck.as_ref())
            .is_none());
        mgr.submit_deck("T", &key(0), deck_of("Island"), &env)
            .expect("a modest deck is admitted");
    }

    /// Completing a tournament reclaims every retained deck: once terminal nothing
    /// can be hosted, so the decks are dropped and stop charging this event's deck
    /// budget and the complete-snapshot bound. REVERT-FAIL: drop the
    /// `release_retained_decks` call in `complete_tournament` and the decks persist,
    /// holding budget for the full 30-day retention window with no way to replace
    /// them.
    #[test]
    fn completing_a_tournament_reclaims_retained_decks() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        mgr.submit_deck("T", &key(0), deck_of("Island"), &env)
            .expect("submit p0");
        mgr.submit_deck("T", &key(1), deck_of("Forest"), &env)
            .expect("submit p1");
        assert!(
            mgr.get("T")
                .expect("t")
                .players
                .iter()
                .all(|p| p.deck.is_some()),
            "both decks are retained while the event runs"
        );
        report_all_pending(&mut mgr, "T", &env);
        mgr.complete_tournament("T", &env).expect("complete");
        assert_eq!(mgr.get("T").expect("t").status, TournamentStatus::Completed);
        assert!(
            mgr.get("T")
                .expect("t")
                .players
                .iter()
                .all(|p| p.deck.is_none()),
            "a completed event retains no decks"
        );
    }

    /// Abandoning a tournament through the inactivity sweep reclaims retained decks
    /// on the same terms as completion — the other terminal transition must not leak
    /// the budget. REVERT-FAIL: drop the `release_retained_decks` call in the
    /// `check_expired` abandon arm and an abandoned event's decks keep charging.
    #[test]
    fn abandoning_a_tournament_reclaims_retained_decks() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        mgr.submit_deck("T", &key(0), deck_of("Island"), &env)
            .expect("submit p0");
        assert!(mgr
            .get("T")
            .expect("t")
            .players
            .iter()
            .any(|p| p.deck.is_some()));
        env.advance_secs(IN_PROGRESS_ABANDON_SECS + 1);
        assert_eq!(
            mgr.check_expired(&env),
            vec![TournamentExpiryEvent::Abandoned("T".to_string())]
        );
        assert_eq!(mgr.get("T").expect("t").status, TournamentStatus::Abandoned);
        assert!(
            mgr.get("T")
                .expect("t")
                .players
                .iter()
                .all(|p| p.deck.is_none()),
            "an abandoned event retains no decks"
        );
    }

    /// `submit_deck` stores a per-entrant deck and `pairing_decks_submitted`
    /// flips to `true` only once every seat has one; a resubmission overwrites.
    #[test]
    fn submit_deck_stores_and_readiness_needs_every_seat() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let pairing = mgr.get("T").expect("t").pairings[0].clone();

        assert!(!mgr.get("T").expect("t").pairing_decks_submitted(&pairing));
        mgr.submit_deck("T", &key(0), deck_of("Island"), &env)
            .expect("submit p0");
        assert!(!mgr.get("T").expect("t").pairing_decks_submitted(&pairing));
        mgr.submit_deck("T", &key(1), deck_of("Forest"), &env)
            .expect("submit p1");
        assert!(mgr.get("T").expect("t").pairing_decks_submitted(&pairing));

        // Resubmission overwrites the held deck (a player may change it until the
        // pairing is hosted).
        mgr.submit_deck("T", &key(0), deck_of("Mountain"), &env)
            .expect("resubmit p0");
        let stored = mgr
            .get("T")
            .expect("t")
            .players
            .iter()
            .find(|p| p.player_key == key(0))
            .and_then(|p| p.deck.clone());
        assert_eq!(stored, Some(deck_of("Mountain")));
    }

    #[test]
    fn submit_deck_cannot_change_a_hosted_entrants_deck() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        mgr.submit_deck("T", &key(0), deck_of("Island"), &env)
            .expect("initial deck");
        mgr.begin_hosting("T", id, &env).expect("host");

        assert!(mgr
            .submit_deck("T", &key(0), deck_of("Mountain"), &env)
            .is_err());
        mgr.begin_hosting("T", id, &env).expect("rehost");
        assert!(mgr
            .submit_deck("T", &key(0), deck_of("Mountain"), &env)
            .is_err());
        let player = mgr
            .get("T")
            .expect("t")
            .players
            .iter()
            .find(|p| p.player_key == key(0))
            .expect("player");
        assert_eq!(player.deck, Some(deck_of("Island")));
    }

    /// `hostable_pairings` yields a pairing only once every seat's deck is in,
    /// hands back each seat's deck in `players` order, and drops the pairing once
    /// it has an outcome (nothing to spawn).
    #[test]
    fn hostable_pairings_gate_on_readiness_and_outcome() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let pairing = mgr.get("T").expect("t").pairings[0].clone();

        // No decks yet -> nothing hostable.
        assert!(mgr.hostable_pairings("T").is_empty());

        mgr.submit_deck("T", &pairing.players[0], deck_of("Island"), &env)
            .expect("submit seat 0");
        // Only one seat ready -> still nothing hostable.
        assert!(mgr.hostable_pairings("T").is_empty());

        mgr.submit_deck("T", &pairing.players[1], deck_of("Forest"), &env)
            .expect("submit seat 1");
        let hostable = mgr.hostable_pairings("T");
        assert_eq!(hostable.len(), 1);
        assert_eq!(hostable[0].pairing_id, pairing.id);
        // Seats come back in `players` order with each seat's own deck.
        assert_eq!(hostable[0].seats[0].player_key, pairing.players[0]);
        assert_eq!(hostable[0].seats[0].deck, deck_of("Island"));
        assert_eq!(hostable[0].seats[1].player_key, pairing.players[1]);
        assert_eq!(hostable[0].seats[1].deck, deck_of("Forest"));

        // Once the pairing has an outcome, it is no longer hostable.
        mgr.begin_hosting("T", pairing.id, &env).expect("host");
        mgr.report_result_system(
            "T",
            pairing.id,
            PodOutcome::Decisive {
                winner: pairing.players[0].clone(),
                game_wins: HashMap::from([
                    (pairing.players[0].clone(), 2),
                    (pairing.players[1].clone(), 1),
                ]),
            },
            &env,
        )
        .expect("system report");
        assert!(mgr.hostable_pairings("T").is_empty());
    }

    /// `submit_deck` refuses an unregistered player and a terminal tournament.
    #[test]
    fn submit_deck_rejects_unregistered_and_terminal() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        assert!(mgr
            .submit_deck("T", "ghost", deck_of("Swamp"), &env)
            .is_err());

        let id = mgr.get("T").expect("t").pairings[0].id;
        mgr.report_result(
            "T",
            id,
            PodOutcome::Decisive {
                winner: key(0),
                game_wins: HashMap::from([(key(0), 2), (key(1), 1)]),
            },
            &env,
        )
        .expect("report");
        mgr.complete_tournament("T", &env).expect("complete");
        assert!(mgr
            .submit_deck("T", &key(0), deck_of("Plains"), &env)
            .is_err());
    }

    // -- unit 7: drops --------------------------------------------------------

    #[test]
    fn head_to_head_drop_forfeits() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        assert_eq!(mgr.get("T").expect("t").pairings[0].outcome, None);

        mgr.drop_player("T", &key(0), &env).expect("drop");
        assert_eq!(
            mgr.get("T")
                .expect("t")
                .pairing(id)
                .expect("pairing")
                .outcome,
            Some(PairingOutcome::Forfeit { winner: key(1) })
        );
        // Scored identically to a normal win.
        let rows = mgr.get("T").expect("t").standings();
        assert_eq!(standing_of(&rows, &key(1)).match_points, 3);
        assert_eq!(standing_of(&rows, &key(0)).match_points, 0);
    }

    #[test]
    fn pod_drop_does_not_auto_resolve() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 4, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;

        mgr.drop_player("T", &key(0), &env).expect("drop");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            None,
            "three active players still play the pod out"
        );
        // A real result from the remaining players is accepted normally.
        mgr.report_result(
            "T",
            id,
            PodOutcome::Decisive {
                winner: key(1),
                game_wins: HashMap::new(),
            },
            &env,
        )
        .expect("report");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").winner(),
            Some(key(1).as_str())
        );
    }

    #[test]
    fn pod_drop_to_last_player_forfeits() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 4, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;

        // Three separate drops: only the third one auto-settles.
        mgr.drop_player("T", &key(0), &env).expect("drop 1");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            None
        );
        mgr.drop_player("T", &key(1), &env).expect("drop 2");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            None
        );
        mgr.drop_player("T", &key(2), &env).expect("drop 3");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").outcome,
            Some(PairingOutcome::Forfeit { winner: key(3) })
        );
    }

    #[test]
    fn resolved_pairing_is_unaffected_by_a_later_drop() {
        let env = FakeEnv::new();
        let mut mgr = swiss(2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let id = mgr.get("T").expect("t").pairings[0].id;
        mgr.report_result(
            "T",
            id,
            PodOutcome::Decisive {
                winner: key(0),
                game_wins: bo3(&key(0), 2, &key(1), 1),
            },
            &env,
        )
        .expect("report");

        mgr.drop_player("T", &key(1), &env).expect("drop");
        assert_eq!(
            mgr.get("T").expect("t").pairing(id).expect("p").winner(),
            Some(key(0).as_str()),
            "a later drop must never rewrite a finished pairing"
        );
    }

    // -- unit 9: result validation --------------------------------------------

    #[test]
    fn bo3_validation_matrix() {
        let pairing = head_to_head_pairing("a", "b");
        let players = undropped(&["a", "b"]);

        let decisive = |winner: &str, wins: HashMap<String, u8>| PodOutcome::Decisive {
            winner: winner.to_string(),
            game_wins: wins,
        };

        // Illegal shapes.
        assert!(
            validate_match_result(
                &pairing,
                &decisive("a", HashMap::new()),
                &players,
                MatchType::Bo3
            )
            .is_err(),
            "empty game_wins must be rejected"
        );
        assert!(validate_match_result(
            &pairing,
            &decisive("a", HashMap::from([("a".to_string(), 2u8)])),
            &players,
            MatchType::Bo3,
        )
        .is_err());
        assert!(validate_match_result(
            &pairing,
            &decisive("a", bo3("a", 1, "b", 0)),
            &players,
            MatchType::Bo3
        )
        .is_err());
        assert!(validate_match_result(
            &pairing,
            &decisive("a", bo3("a", 0, "b", 0)),
            &players,
            MatchType::Bo3
        )
        .is_err());
        assert!(validate_match_result(
            &pairing,
            &decisive("a", bo3("a", 2, "b", 2)),
            &players,
            MatchType::Bo3
        )
        .is_err());
        assert!(validate_match_result(
            &pairing,
            &decisive("a", bo3("a", 3, "b", 0)),
            &players,
            MatchType::Bo3
        )
        .is_err());
        // Right tally, wrong winner named.
        assert!(validate_match_result(
            &pairing,
            &decisive("b", bo3("a", 2, "b", 1)),
            &players,
            MatchType::Bo3
        )
        .is_err());
        // A key that is not in the pairing at all.
        assert!(validate_match_result(
            &pairing,
            &decisive("c", bo3("a", 2, "b", 0)),
            &players,
            MatchType::Bo3
        )
        .is_err());
        assert!(validate_match_result(
            &pairing,
            &decisive("a", bo3("a", 2, "c", 0)),
            &players,
            MatchType::Bo3
        )
        .is_err());

        // The four legal completed tallies, with the correct winner.
        for (wa, wb, winner) in [(2u8, 0u8, "a"), (2, 1, "a"), (0, 2, "b"), (1, 2, "b")] {
            validate_match_result(
                &pairing,
                &decisive(winner, bo3("a", wa, "b", wb)),
                &players,
                MatchType::Bo3,
            )
            .unwrap_or_else(|e| panic!("{wa}-{wb} to {winner} must validate: {e}"));
        }
        // A draw never carries game wins and is always legal.
        validate_match_result(&pairing, &PodOutcome::Draw, &players, MatchType::Bo3).expect("draw");
    }

    #[test]
    fn pod_result_validation_requires_empty_game_wins() {
        let pairing = TournamentPairing {
            id: 0,
            round: 1,
            players: vec!["a".into(), "b".into(), "c".into(), "d".into()],
            outcome: None,
        };
        let players = undropped(&["a", "b", "c", "d"]);

        // Winner membership alone is enough at pod arity.
        validate_match_result(
            &pairing,
            &PodOutcome::Decisive {
                winner: "c".to_string(),
                game_wins: HashMap::new(),
            },
            &players,
            MatchType::Bo1,
        )
        .expect("pod decisive with no game wins");

        assert!(validate_match_result(
            &pairing,
            &PodOutcome::Decisive {
                winner: "c".to_string(),
                game_wins: HashMap::from([("c".to_string(), 1u8)]),
            },
            &players,
            MatchType::Bo1,
        )
        .is_err());
    }

    #[test]
    fn bo1_result_rejects_a_winner_outside_the_pairing() {
        // The `pairing.players.contains(winner)` guard at the top of `Decisive`
        // runs before the match-type branch, so a single-game (Bo1 / pod)
        // result naming a player who never sat in the pairing is rejected
        // exactly like a Bo3 one. There is no match-type-specific bypass: the
        // Bo1 arm only checks the game-win tally, never re-opening membership.
        let outsider = "z".to_string();
        let empty = || PodOutcome::Decisive {
            winner: outsider.clone(),
            game_wins: HashMap::new(),
        };

        // Head-to-head Bo1.
        let duel = head_to_head_pairing("a", "b");
        let duel_players = undropped(&["a", "b", "z"]);
        assert!(
            validate_match_result(&duel, &empty(), &duel_players, MatchType::Bo1).is_err(),
            "an outsider cannot be recorded as the Bo1 head-to-head winner"
        );
        // A seated member is still accepted at the same shape.
        validate_match_result(
            &duel,
            &PodOutcome::Decisive {
                winner: "a".to_string(),
                game_wins: HashMap::new(),
            },
            &duel_players,
            MatchType::Bo1,
        )
        .expect("a seated member is a valid Bo1 winner");

        // Pod (also single-game, so also MatchType::Bo1).
        let pod = TournamentPairing {
            id: 0,
            round: 1,
            players: vec!["a".into(), "b".into(), "c".into(), "d".into()],
            outcome: None,
        };
        let pod_players = undropped(&["a", "b", "c", "d", "z"]);
        assert!(
            validate_match_result(&pod, &empty(), &pod_players, MatchType::Bo1).is_err(),
            "an outsider cannot be recorded as the single-game pod winner"
        );
    }

    #[test]
    fn dropped_player_cannot_be_credited_a_win() {
        let pairing = head_to_head_pairing("a", "b");
        let mut players = undropped(&["a", "b"]);
        players[0].dropped = true;

        // `a` is still a legitimate member of `pairing.players` — membership
        // alone does not close this gap.
        assert!(pairing.players.iter().any(|i| i == "a"));
        assert!(validate_match_result(
            &pairing,
            &PodOutcome::Decisive {
                winner: "a".to_string(),
                game_wins: bo3("a", 2, "b", 0),
            },
            &players,
            MatchType::Bo3,
        )
        .is_err());
        // The player who did not drop can still be credited.
        validate_match_result(
            &pairing,
            &PodOutcome::Decisive {
                winner: "b".to_string(),
                game_wins: bo3("a", 0, "b", 2),
            },
            &players,
            MatchType::Bo3,
        )
        .expect("undropped winner");
    }

    // -- unit 10: replay-safe reporting ---------------------------------------

    #[test]
    fn correction_overwrites_not_accumulates() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let round_one: Vec<(PairingId, Vec<String>)> = mgr
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .map(|p| (p.id, p.players.clone()))
            .collect();
        let (id, seats) = round_one[0].clone();
        let (winner, loser) = (seats[0].clone(), seats[1].clone());

        report_all_pending(&mut mgr, "T", &env);
        // A later round is generated from the pre-correction standings.
        mgr.generate_pairings("T", &env).expect("round 2");
        let pairing_count = mgr.get("T").expect("t").pairings.len();
        let opponents_before = prior_opponents(&winner, &mgr.get("T").expect("t").pairings);

        // Correct round 1: the other player actually won, 2-1.
        mgr.report_result(
            "T",
            id,
            PodOutcome::Decisive {
                winner: loser.clone(),
                game_wins: bo3(&loser, 2, &winner, 1),
            },
            &env,
        )
        .expect("correction");

        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.pairings.len(), pairing_count, "no pairing was added");
        assert_eq!(meta.pairing(id).expect("p").winner(), Some(loser.as_str()));

        let rows = meta.standings();
        // Exactly one win's worth of points for the corrected winner from
        // round 1, and zero residue for the original winner.
        assert_eq!(standing_of(&rows, &loser).match_points, 3);
        assert_eq!(standing_of(&rows, &winner).match_points, 0);
        assert_eq!(standing_of(&rows, &loser).matches_played, 1);
        assert_eq!(standing_of(&rows, &winner).matches_played, 1);
        // Opponent history is derived, so it is unchanged by a correction.
        assert_eq!(prior_opponents(&winner, &meta.pairings), opponents_before);

        // Reporting the identical outcome again is a no-op, not an error.
        let before = meta.pairing(id).expect("p").clone();
        mgr.report_result(
            "T",
            id,
            PodOutcome::Decisive {
                winner: loser.clone(),
                game_wins: bo3(&loser, 2, &winner, 1),
            },
            &env,
        )
        .expect("idempotent re-report");
        assert_eq!(mgr.get("T").expect("t").pairing(id).expect("p"), &before);

        // A bye is server-assigned and cannot be overwritten by a report.
        let mut odd = swiss(3, 2, &env);
        odd.generate_pairings("T", &env).expect("round 1");
        let bye_id = odd
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .find(|p| p.outcome == Some(PairingOutcome::Bye))
            .expect("a bye")
            .id;
        assert!(odd
            .report_result(
                "T",
                bye_id,
                PodOutcome::Decisive {
                    winner: key(0),
                    game_wins: HashMap::new()
                },
                &env
            )
            .is_err());
    }

    // -- unit 8: standings / tiebreaks ----------------------------------------

    #[test]
    fn tiebreak_order_and_floor_are_arity_selected() {
        assert_eq!(
            TiebreakOrder::for_arity(MatchArity::HEAD_TO_HEAD),
            TiebreakOrder::HeadToHead
        );
        for seats in [3u8, 4, 6, 128] {
            assert_eq!(
                TiebreakOrder::for_arity(arity(seats)),
                TiebreakOrder::Multiplayer,
                "arity {seats}"
            );
        }
        // One shared formula, not a hardcoded 0.33 / 0.14 pair.
        let head_to_head = ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD);
        let pod = ScoringPolicy::default_for_arity(MatchArity::COMMANDER_POD);
        assert!((head_to_head.tiebreak_floor() - 1.0 / 3.0).abs() < 1e-12);
        assert!((pod.tiebreak_floor() - 1.0 / 7.0).abs() < 1e-12);
        // And it follows an organizer override rather than a constant.
        let custom = ScoringPolicy::new(5, 1, 0).expect("policy");
        assert!((custom.tiebreak_floor() - 0.2).abs() < 1e-12);
    }

    #[test]
    fn standings_compute_the_selected_axes() {
        let env = FakeEnv::new();

        // Head-to-head: a bye scores as a win at win_points and as 2-0 for the
        // player's own game-win percentage, but contributes no opponents.
        let mut duel = swiss(3, 2, &env);
        duel.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut duel, "T", &env);
        let meta = duel.get("T").expect("t");
        let rows = meta.standings();
        let bye_taker = meta
            .pairings
            .iter()
            .find(|p| p.players.len() == 1)
            .expect("a bye")
            .players[0]
            .clone();
        let bye_row = standing_of(&rows, &bye_taker);
        assert_eq!(bye_row.byes, 1);
        assert_eq!(bye_row.matches_played, 0, "a bye is not a match played");
        assert_eq!(bye_row.match_points, 3);
        match bye_row.tiebreaks {
            Tiebreaks::HeadToHead {
                game_win_pct,
                opponents_match_win_pct,
                ..
            } => {
                assert!((game_win_pct - 1.0).abs() < 1e-12, "bye counts 2-0");
                // No real opponents that round: the average falls back to the
                // shared floor rather than zero-filling.
                assert!((opponents_match_win_pct - 1.0 / 3.0).abs() < 1e-12);
            }
            Tiebreaks::Multiplayer { .. } => panic!("arity 2 must select the MTR order"),
        }

        // Pods select MSTR's axes, including one 1v1 has no analogue for.
        let mut pods = swiss(4, 4, &env);
        pods.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut pods, "T", &env);
        let rows = pods.get("T").expect("t").standings();
        assert_eq!(rows[0].match_points, 7, "MSTR 2n-1 at a 4-player pod");
        match rows[0].tiebreaks {
            Tiebreaks::Multiplayer {
                match_win_pct,
                opponents_avg_match_points,
                ..
            } => {
                assert!((match_win_pct - 1.0).abs() < 1e-12);
                assert!(opponents_avg_match_points.abs() < 1e-12, "three losers");
            }
            Tiebreaks::HeadToHead { .. } => panic!("arity 4 must select the MSTR order"),
        }
        // Best first.
        assert!(rows[0].match_points >= rows[3].match_points);
    }

    #[test]
    fn bo1_head_to_head_counts_the_single_game_in_game_win_percentage() {
        // Regression (MTR §3.1): a Bo1 decisive result carries an empty
        // `game_wins`, but the one game that was played still counts. Before the
        // fix both players fell to the `1 / win_points` floor because
        // `games_played` stayed 0; now the winner is 1-0 (100%) and the loser
        // 0-1 (0%, floored). This is the single-game single-elimination path.
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        mgr.create_tournament(
            "T",
            CreateTournamentRequest {
                name: "Single-Game Duel".to_string(),
                arity: MatchArity::HEAD_TO_HEAD,
                scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                bracket: BracketShape::SingleElimination,
                total_rounds: None,
                plus_rounds: None,
                format: None,
                match_type: Some(MatchType::Bo1),
            },
            &env,
        )
        .expect("create Bo1 head-to-head");
        join_n(&mut mgr, "T", 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");

        let pairing = mgr.get("T").expect("t").pairings[0].clone();
        let (winner, loser) = (pairing.players[0].clone(), pairing.players[1].clone());
        // A single-game report: no per-game tally, exactly as the Bo1 wire shape.
        mgr.report_result(
            "T",
            pairing.id,
            PodOutcome::Decisive {
                winner: winner.clone(),
                game_wins: HashMap::new(),
            },
            &env,
        )
        .expect("single-game report");

        let rows = mgr.get("T").expect("t").standings();
        let gwp = |player: &str| match standing_of(&rows, player).tiebreaks {
            Tiebreaks::HeadToHead { game_win_pct, .. } => game_win_pct,
            Tiebreaks::Multiplayer { .. } => panic!("head-to-head must select the MTR order"),
        };
        let floor = 1.0 / 3.0;
        assert!(
            (gwp(&winner) - 1.0).abs() < 1e-12,
            "the Bo1 winner won the only game played"
        );
        assert!(
            (gwp(&loser) - floor).abs() < 1e-12,
            "the Bo1 loser is 0-1, floored — not the same value as the winner"
        );
        assert!(
            gwp(&winner) > gwp(&loser),
            "the winner must outrank the loser on game-win percentage"
        );
    }

    // -- single elimination ----------------------------------------------------

    #[test]
    fn single_elimination_pairs_by_seed_then_advances_winners() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        create(
            &mut mgr,
            "SE",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut mgr, "SE", 8, &env);
        mgr.generate_pairings("SE", &env).expect("round 1");

        let round_one: Vec<Vec<String>> = mgr
            .get("SE")
            .expect("t")
            .pairings
            .iter()
            .map(|p| p.players.clone())
            .collect();
        assert_eq!(round_one.len(), 4);
        assert_eq!(round_one[0], vec![key(0), key(7)]);
        assert_eq!(round_one[3], vec![key(3), key(4)]);

        report_all_pending(&mut mgr, "SE", &env);
        mgr.generate_pairings("SE", &env).expect("round 2");
        let round_two: Vec<Vec<String>> = mgr
            .get("SE")
            .expect("t")
            .pairings
            .iter()
            .filter(|p| p.round == 2)
            .map(|p| p.players.clone())
            .collect();
        assert_eq!(round_two, vec![vec![key(0), key(1)], vec![key(2), key(3)]]);

        // A field outside the supported range is rejected outright — above
        // MTR Appendix E's cut, and below a pairable field. Counts *inside*
        // the range that are not powers of two are not rejected; they take
        // byes (see `single_elimination_byes_seed_the_top_of_the_bracket`).
        for n in [SINGLE_ELIMINATION_MAX_PLAYERS + 1, 12] {
            let mut oversized = TournamentManager::new();
            let code = format!("SE{n}");
            create(
                &mut oversized,
                &code,
                MatchArity::HEAD_TO_HEAD,
                BracketShape::SingleElimination,
                &env,
            );
            join_n(&mut oversized, &code, n, &env);
            let err = oversized
                .generate_pairings(&code, &env)
                .expect_err("field is larger than the Appendix E cut");
            assert!(err.contains(&n.to_string()), "{err}");
        }

        let mut solo = TournamentManager::new();
        create(
            &mut solo,
            "SE1",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut solo, "SE1", SINGLE_ELIMINATION_MIN_PLAYERS - 1, &env);
        assert!(solo.generate_pairings("SE1", &env).is_err());
    }

    #[test]
    fn single_elimination_rejects_a_draw_and_advances_the_reported_winner() {
        // A draw has no winner (`TournamentPairing::winner()` is `None`), so a
        // single-elimination bracket could never seed the next round from it.
        // The draw report is refused and the pairing stays unresolved; a
        // decisive report is accepted and advances the winner to round 2.
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        create(
            &mut mgr,
            "SE",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut mgr, "SE", 4, &env);
        mgr.generate_pairings("SE", &env).expect("round 1");

        let round_one: Vec<(PairingId, Vec<String>)> = mgr
            .get("SE")
            .expect("t")
            .pairings
            .iter()
            .map(|p| (p.id, p.players.clone()))
            .collect();
        assert_eq!(round_one.len(), 2);

        // A draw is refused for a single-elimination pairing, and the pairing is
        // left unresolved so nothing can advance from it.
        let first_id = round_one[0].0;
        let err = mgr
            .report_result("SE", first_id, PodOutcome::Draw, &env)
            .expect_err("single-elimination cannot accept a draw");
        assert!(err.contains("single-elimination"), "{err}");
        assert!(mgr
            .get("SE")
            .expect("t")
            .pairing(first_id)
            .expect("p")
            .outcome
            .is_none());

        // A decisive result is accepted; round 2 is seeded from the winners.
        for (id, seats) in &round_one {
            mgr.report_result(
                "SE",
                *id,
                PodOutcome::Decisive {
                    winner: seats[0].clone(),
                    game_wins: bo3(&seats[0], 2, &seats[1], 0),
                },
                &env,
            )
            .expect("decisive report advances the bracket");
        }
        mgr.generate_pairings("SE", &env).expect("round 2");
        let round_two: Vec<Vec<String>> = mgr
            .get("SE")
            .expect("t")
            .pairings
            .iter()
            .filter(|p| p.round == 2)
            .map(|p| p.players.clone())
            .collect();
        assert_eq!(
            round_two,
            vec![vec![round_one[0].1[0].clone(), round_one[1].1[0].clone()]],
            "the two round-1 winners meet in round 2"
        );
    }

    /// A 5/6/7-player single-elimination field — squarely inside MTR
    /// Appendix E's 4-8 cut, and previously rejected outright — pairs by
    /// rounding up to the next power of two and giving the surplus slots to
    /// the *top* seeds as byes, then advances bye recipients and real match
    /// winners through the identical path.
    #[test]
    fn single_elimination_byes_seed_the_top_of_the_bracket() {
        let env = FakeEnv::new();

        // The whole accepted range pairs; the byes always land on the top
        // seeds, and the count is exactly the shortfall to the next power of
        // two.
        for n in SINGLE_ELIMINATION_MIN_PLAYERS..=SINGLE_ELIMINATION_MAX_PLAYERS {
            let mut mgr = TournamentManager::new();
            create(
                &mut mgr,
                "SE",
                MatchArity::HEAD_TO_HEAD,
                BracketShape::SingleElimination,
                &env,
            );
            join_n(&mut mgr, "SE", n, &env);
            mgr.generate_pairings("SE", &env)
                .unwrap_or_else(|e| panic!("{n}-player bracket must pair: {e}"));

            let meta = mgr.get("SE").expect("t");
            let slots = n.next_power_of_two();
            assert_eq!(meta.pairings.len(), slots / 2, "{n} players");
            // The reported round count is this bracket's own depth — the
            // number of halvings from `slots` to one survivor — not the Swiss
            // table's flat 3 for the whole 2-8 range.
            assert_eq!(
                meta.total_rounds(),
                slots.trailing_zeros(),
                "{n} players: round count is the bracket's depth"
            );

            let byes: Vec<String> = meta
                .pairings
                .iter()
                .filter(|p| p.outcome == Some(PairingOutcome::Bye))
                .map(|p| p.players[0].clone())
                .collect();
            let expected_byes: Vec<String> = (0..slots - n).map(key).collect();
            assert_eq!(
                byes, expected_byes,
                "{n} players: byes belong to the top seeds, in seed order"
            );
            // Every non-bye pairing seats exactly two players, and nobody is
            // seated twice or dropped from the bracket.
            let mut seated: Vec<String> = meta
                .pairings
                .iter()
                .flat_map(|p| p.players.clone())
                .collect();
            seated.sort();
            let mut everyone: Vec<String> = (0..n).map(key).collect();
            everyone.sort();
            assert_eq!(seated, everyone, "{n} players: every entrant is seated");
            for pairing in &meta.pairings {
                assert!(
                    (1..=2).contains(&pairing.players.len()),
                    "{n} players: head-to-head seats or a single-seat bye"
                );
                assert_eq!(
                    pairing.outcome.is_some(),
                    pairing.players.len() == 1,
                    "{n} players: exactly the one-seat pairings are pre-resolved byes"
                );
            }
        }

        // Six players in detail: seeds 1-2 bye, 3v6 and 4v5 played, and both
        // kinds of round-1 result advance together into round 2.
        let mut six = TournamentManager::new();
        create(
            &mut six,
            "SE6",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut six, "SE6", 6, &env);
        six.generate_pairings("SE6", &env).expect("round 1");
        let round_one: Vec<Vec<String>> = six
            .get("SE6")
            .expect("t")
            .pairings
            .iter()
            .map(|p| p.players.clone())
            .collect();
        assert_eq!(
            round_one,
            vec![
                vec![key(0)],
                vec![key(1)],
                vec![key(2), key(5)],
                vec![key(3), key(4)],
            ]
        );
        // A bye scores as a win, exactly as it does in Swiss.
        let rows = six.get("SE6").expect("t").standings();
        assert_eq!(standing_of(&rows, &key(0)).match_points, 3);
        assert_eq!(standing_of(&rows, &key(5)).match_points, 0);

        report_all_pending(&mut six, "SE6", &env);
        six.generate_pairings("SE6", &env).expect("round 2");
        let round_two: Vec<Vec<String>> = six
            .get("SE6")
            .expect("t")
            .pairings
            .iter()
            .filter(|p| p.round == 2)
            .map(|p| p.players.clone())
            .collect();
        assert_eq!(
            round_two,
            vec![vec![key(0), key(1)], vec![key(2), key(3)]],
            "both bye recipients and both match winners advance"
        );

        // ...and on to a single final, in the 3 rounds a 6-player bracket is
        // deep (8 slots -> 4 -> 2 -> 1).
        assert_eq!(six.get("SE6").expect("t").total_rounds(), 3);
        report_all_pending(&mut six, "SE6", &env);
        six.generate_pairings("SE6", &env).expect("round 3");
        let final_round: Vec<Vec<String>> = six
            .get("SE6")
            .expect("t")
            .pairings
            .iter()
            .filter(|p| p.round == 3)
            .map(|p| p.players.clone())
            .collect();
        assert_eq!(final_round, vec![vec![key(0), key(2)]]);
        report_all_pending(&mut six, "SE6", &env);
        assert!(
            six.generate_pairings("SE6", &env).is_err(),
            "the bracket is decided"
        );

        // Five players: three byes, one match, and a bye recipient meets a
        // match winner in round 2.
        let mut five = TournamentManager::new();
        create(
            &mut five,
            "SE5",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut five, "SE5", 5, &env);
        five.generate_pairings("SE5", &env).expect("round 1");
        assert_eq!(
            five.get("SE5")
                .expect("t")
                .pairings
                .iter()
                .map(|p| p.players.clone())
                .collect::<Vec<_>>(),
            vec![
                vec![key(0)],
                vec![key(1)],
                vec![key(2)],
                vec![key(3), key(4)],
            ]
        );
        report_all_pending(&mut five, "SE5", &env);
        five.generate_pairings("SE5", &env).expect("round 2");
        assert_eq!(
            five.get("SE5")
                .expect("t")
                .pairings
                .iter()
                .filter(|p| p.round == 2)
                .map(|p| p.players.clone())
                .collect::<Vec<_>>(),
            vec![vec![key(0), key(1)], vec![key(2), key(3)]]
        );
    }

    // -- round-advancement and completion guards --------------------------------

    /// A round is finished before the next one is paired. Pairing around an
    /// unreported match would seed the new round from standings that are wrong
    /// by exactly that match, and strand a pairing that a later
    /// `complete_tournament` would make permanently unreportable.
    #[test]
    fn generate_pairings_rejects_an_unfinished_round() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let round_one: Vec<(PairingId, Vec<String>)> = mgr
            .get("T")
            .expect("t")
            .pairings
            .iter()
            .map(|p| (p.id, p.players.clone()))
            .collect();
        assert_eq!(round_one.len(), 2);

        // Report one of the two; the other is still pending.
        let (reported, seats) = round_one[0].clone();
        mgr.report_result(
            "T",
            reported,
            PodOutcome::Decisive {
                winner: seats[0].clone(),
                game_wins: bo3(&seats[0], 2, &seats[1], 0),
            },
            &env,
        )
        .expect("report");

        let straggler = round_one[1].0;
        let err = mgr
            .generate_pairings("T", &env)
            .expect_err("round 2 must wait for round 1");
        assert!(err.contains(&straggler.to_string()), "{err}");
        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.current_round, 1, "the rejected call advanced nothing");
        assert_eq!(meta.pairings.len(), 2, "no pairing was generated");

        // Settling the straggler unblocks the next round.
        report_all_pending(&mut mgr, "T", &env);
        mgr.generate_pairings("T", &env).expect("round 2");
        assert_eq!(mgr.get("T").expect("t").current_round, 2);

        // A drop that auto-forfeits is the other way to settle one.
        let env2 = FakeEnv::new();
        let mut dropped = swiss(4, 2, &env2);
        dropped.generate_pairings("T", &env2).expect("round 1");
        assert!(dropped.generate_pairings("T", &env2).is_err());
        for i in 0..4 {
            dropped.drop_player("T", &key(i), &env2).expect("drop");
        }
        // Every pairing lost a player, so every pairing forfeited.
        assert!(dropped
            .get("T")
            .expect("t")
            .first_unresolved_pairing()
            .is_none());
    }

    /// The configured round count is a ceiling on round *generation*. Without
    /// this an event created with `total_rounds: Some(1)` could settle round 1
    /// and pair round 2, then repeat indefinitely, leaving the override — and
    /// the schedule every client is shown — with no authority at all.
    #[test]
    fn generate_pairings_refuses_to_pair_past_the_override_round_total() {
        let env = FakeEnv::new();
        let mut mgr = swiss_capped(4, 2, 1, &env);
        assert_eq!(
            mgr.get("T").expect("t").total_rounds(),
            1,
            "the override is the authority"
        );

        mgr.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut mgr, "T", &env);

        // Snapshotting the whole record, not just `current_round`: the
        // rejection has to be a pure no-op, and a `Debug` comparison catches a
        // field this test never thought to name (a bumped `last_activity_at`,
        // a half-extended pairing list, a status flip).
        let before = format!("{:?}", mgr.get("T").expect("t"));
        let err = mgr
            .generate_pairings("T", &env)
            .expect_err("round 2 is past the configured total");
        assert!(err.contains("scheduled for 1 round(s)"), "{err}");
        assert!(err.contains("already at round 1"), "{err}");
        assert_eq!(
            format!("{:?}", mgr.get("T").expect("t")),
            before,
            "the rejected call mutated the tournament"
        );

        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.current_round, 1, "no round was advanced");
        assert_eq!(meta.pairings.len(), 2, "no pairing was generated");
        assert_eq!(meta.status, TournamentStatus::InProgress);

        // Guard ordering: a tournament that is both terminal *and* at its
        // ceiling reports that it is over, not that it is full.
        mgr.complete_tournament("T", &env).expect("complete");
        let terminal = mgr
            .generate_pairings("T", &env)
            .expect_err("a completed tournament pairs nothing");
        assert!(terminal.contains("no longer running"), "{terminal}");
    }

    /// The paired positive case for the ceiling: a tournament below its total
    /// still advances normally, so the guard costs no legitimate round.
    #[test]
    fn generate_pairings_still_advances_below_the_round_total() {
        let env = FakeEnv::new();
        let mut mgr = swiss_capped(4, 2, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut mgr, "T", &env);

        // 1 < 2 — the round the ceiling still allows.
        mgr.generate_pairings("T", &env).expect("round 2");
        assert_eq!(mgr.get("T").expect("t").current_round, 2);
        report_all_pending(&mut mgr, "T", &env);

        // 2 >= 2 — the first one it does not.
        let err = mgr
            .generate_pairings("T", &env)
            .expect_err("round 3 is past the configured total");
        assert!(err.contains("scheduled for 2 round(s)"), "{err}");
        assert_eq!(mgr.get("T").expect("t").current_round, 2);
    }

    /// The same ceiling, with no override in play: `total_rounds()` resolves
    /// through `default_total_rounds`, and the computed count binds exactly as
    /// hard as an organizer-set one.
    #[test]
    fn generate_pairings_refuses_to_pair_past_the_default_round_total() {
        let env = FakeEnv::new();
        // 8 players in 4-player pods: MSTR's table gives 2 rounds — the
        // smallest count the Swiss default produces, so the ceiling is two
        // reported rounds away rather than three.
        let mut mgr = swiss(8, 4, &env);
        {
            let meta = mgr.get("T").expect("t");
            assert!(
                meta.total_rounds_override.is_none(),
                "this is the computed-default path"
            );
            assert_eq!(meta.total_rounds(), 2);
        }

        mgr.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut mgr, "T", &env);
        mgr.generate_pairings("T", &env).expect("round 2");
        report_all_pending(&mut mgr, "T", &env);

        let before = format!("{:?}", mgr.get("T").expect("t"));
        let err = mgr
            .generate_pairings("T", &env)
            .expect_err("round 3 is past the computed total");
        assert!(err.contains("scheduled for 2 round(s)"), "{err}");
        assert!(err.contains("already at round 2"), "{err}");
        assert_eq!(
            format!("{:?}", mgr.get("T").expect("t")),
            before,
            "the rejected call mutated the tournament"
        );

        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.current_round, 2, "no round was advanced");
        assert_eq!(meta.status, TournamentStatus::InProgress);
    }

    /// The ceiling binds against a *latched* schedule, not a live one. Three
    /// players is the sharp case: the bracket is two rounds deep (4 slots ->
    /// 2 -> 1), but a single round-1 drop leaves two active players, whose
    /// live `default_total_rounds` is one round — so an unlatched recompute
    /// would have the ceiling refuse the bracket's own final.
    #[test]
    fn single_elimination_drop_does_not_shorten_the_latched_final() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        create(
            &mut mgr,
            "SE",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::SingleElimination,
            &env,
        );
        join_n(&mut mgr, "SE", 3, &env);

        mgr.generate_pairings("SE", &env).expect("round 1");
        {
            let meta = mgr.get("SE").expect("t");
            assert!(
                meta.total_rounds_override.is_none(),
                "this is the computed-default path"
            );
            assert_eq!(
                meta.resolved_total_rounds,
                Some(2),
                "round 1 latches the bracket's depth"
            );
            assert_eq!(meta.total_rounds(), 2);
            // Seed 1 takes the bye; seeds 2 and 3 play the semifinal.
            let round_one: Vec<Vec<String>> =
                meta.pairings.iter().map(|p| p.players.clone()).collect();
            assert_eq!(round_one, vec![vec![key(0)], vec![key(1), key(2)]]);
        }

        // A drop mid-round-1: it forfeits the match it leaves one-sided and
        // takes the active field down to two.
        mgr.drop_player("SE", &key(2), &env).expect("drop");
        {
            let meta = mgr.get("SE").expect("t");
            assert_eq!(meta.active_player_count(), 2);
            assert_eq!(
                meta.pairing(1).expect("the semifinal").outcome,
                Some(PairingOutcome::Forfeit { winner: key(1) }),
                "the drop settles the pairing it emptied"
            );
            assert_eq!(
                default_total_rounds(BracketShape::SingleElimination, MatchArity::HEAD_TO_HEAD, 2),
                1,
                "the count an unlatched recompute would now produce"
            );
            assert_eq!(
                meta.total_rounds(),
                2,
                "the drop must not shorten a schedule already being played"
            );
            assert!(meta.first_unresolved_pairing().is_none());
        }

        // ...so the final the bracket still owes actually pairs: the bye
        // recipient against the forfeit winner.
        mgr.generate_pairings("SE", &env)
            .expect("round 2 is the bracket's final");
        {
            let meta = mgr.get("SE").expect("t");
            assert_eq!(meta.current_round, 2);
            let final_round: Vec<Vec<String>> = meta
                .pairings
                .iter()
                .filter(|p| p.round == 2)
                .map(|p| p.players.clone())
                .collect();
            assert_eq!(final_round, vec![vec![key(0), key(1)]]);
        }

        // The ceiling still binds at the latched value: the latch buys back
        // exactly the rounds the bracket was scheduled for, and no more.
        report_all_pending(&mut mgr, "SE", &env);
        let err = mgr
            .generate_pairings("SE", &env)
            .expect_err("round 3 is past a two-round bracket");
        assert!(err.contains("scheduled for 2 round(s)"), "{err}");
    }

    /// The same latch on the Swiss path, where the shrink is a table row
    /// rather than a bracket depth: 9 head-to-head players schedule 4 rounds
    /// (2^4 >= 9) and 8 schedule 3, so one drop would otherwise cancel the
    /// last round of an event already under way. Running all four rounds also
    /// pins the latch's idempotence — a re-latch at round 2 would drop the
    /// count to 3 and make round 4 unpairable.
    #[test]
    fn swiss_drop_does_not_shorten_the_latched_round_count() {
        let env = FakeEnv::new();
        let mut mgr = swiss(9, 2, &env);
        assert_eq!(
            mgr.get("T").expect("t").total_rounds(),
            4,
            "9 players: the smallest r with 2^r >= 9"
        );

        mgr.generate_pairings("T", &env).expect("round 1");
        assert_eq!(
            mgr.get("T").expect("t").resolved_total_rounds,
            Some(4),
            "round 1 latches the computed default"
        );

        mgr.drop_player("T", &key(8), &env).expect("drop");
        {
            let meta = mgr.get("T").expect("t");
            assert_eq!(meta.active_player_count(), 8);
            assert_eq!(
                default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, 8),
                3,
                "the count an unlatched recompute would now produce"
            );
            assert_eq!(
                meta.total_rounds(),
                4,
                "the drop must not shorten a schedule already being played"
            );
        }

        // Every scheduled round runs, including the fourth an unlatched
        // recompute would have refused.
        for next in 2..=4u32 {
            report_all_pending(&mut mgr, "T", &env);
            mgr.generate_pairings("T", &env)
                .unwrap_or_else(|e| panic!("round {next}: {e}"));
            let meta = mgr.get("T").expect("t");
            assert_eq!(meta.current_round, next);
            assert_eq!(
                meta.total_rounds(),
                4,
                "round {next} did not re-latch a shorter schedule"
            );
        }

        // ...and the ceiling still binds at the latched value.
        report_all_pending(&mut mgr, "T", &env);
        let err = mgr
            .generate_pairings("T", &env)
            .expect_err("round 5 is past the scheduled total");
        assert!(err.contains("scheduled for 4 round(s)"), "{err}");
        assert!(err.contains("already at round 4"), "{err}");
    }

    /// "Automatic + N" adds N to the live default, and the round-1 latch carries
    /// the "+N" the same way it carries the base — a later drop cannot strip it.
    #[test]
    fn plus_rounds_adds_to_the_default_and_latches_with_it() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        mgr.create_tournament(
            "T",
            CreateTournamentRequest {
                name: "Plus".to_string(),
                arity: MatchArity::HEAD_TO_HEAD,
                scoring: ScoringPolicy::default(),
                bracket: BracketShape::Swiss,
                total_rounds: None,
                plus_rounds: Some(2),
                format: None,
                match_type: None,
            },
            &env,
        )
        .expect("create");
        join_n(&mut mgr, "T", 8, &env);

        let base = default_total_rounds(BracketShape::Swiss, MatchArity::HEAD_TO_HEAD, 8);
        assert_eq!(
            mgr.get("T").expect("t").total_rounds(),
            base + 2,
            "the live default carries the +N addend"
        );

        // Round 1 latches base + N; a later drop must not strip the +N.
        mgr.generate_pairings("T", &env).expect("round 1");
        mgr.drop_player("T", &key(7), &env).expect("drop");
        assert_eq!(
            mgr.get("T").expect("t").total_rounds(),
            base + 2,
            "the latched schedule keeps the +N across a drop"
        );
    }

    /// The game-format label is stored on the meta and projected onto the
    /// summary unchanged — the tournament carries the label, nothing more.
    #[test]
    fn format_is_stored_on_the_meta_and_projected_to_the_summary() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        mgr.create_tournament(
            "T",
            CreateTournamentRequest {
                name: "Commander Night".to_string(),
                arity: MatchArity::COMMANDER_POD,
                scoring: ScoringPolicy::default_for_arity(MatchArity::COMMANDER_POD),
                bracket: BracketShape::Swiss,
                total_rounds: None,
                plus_rounds: None,
                format: Some(GameFormat::Commander),
                match_type: None,
            },
            &env,
        )
        .expect("create");

        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.format, Some(GameFormat::Commander));
        let summary = crate::protocol::TournamentSummary::from(meta);
        assert_eq!(
            summary.format,
            Some(GameFormat::Commander),
            "the From<&TournamentMeta> projection carries the label"
        );
    }

    #[test]
    fn default_match_type_is_bo3_head_to_head_and_bo1_for_pods() {
        assert_eq!(default_match_type(MatchArity::HEAD_TO_HEAD), MatchType::Bo3);
        assert_eq!(
            default_match_type(MatchArity::COMMANDER_POD),
            MatchType::Bo1
        );
        assert_eq!(default_match_type(arity(8)), MatchType::Bo1);
    }

    /// The single-game path: a 2-player Bo1 match reports one winner and an
    /// EMPTY `game_wins`, exactly like a pod — no completed-Bo3 tally required,
    /// and a tally is rejected. This is what lets a single-game single-elim run.
    #[test]
    fn bo1_head_to_head_validates_a_single_game_result() {
        let pairing = head_to_head_pairing("a", "b");
        let players = undropped(&["a", "b"]);
        validate_match_result(
            &pairing,
            &PodOutcome::Decisive {
                winner: "a".to_string(),
                game_wins: HashMap::new(),
            },
            &players,
            MatchType::Bo1,
        )
        .expect("Bo1 head-to-head single-game result validates");
        assert!(
            validate_match_result(
                &pairing,
                &PodOutcome::Decisive {
                    winner: "a".to_string(),
                    game_wins: bo3("a", 2, "b", 0),
                },
                &players,
                MatchType::Bo1,
            )
            .is_err(),
            "a Bo3 tally is illegal under Bo1"
        );
    }

    /// Create-time resolution of `match_type`: omitted resolves to the arity
    /// default (preserving pre-8 behaviour), an explicit head-to-head Bo1 is
    /// accepted (single-game single-elimination), and an explicit `Bo3` at pod
    /// arity is rejected (Bo3 is inherently 2-player).
    #[test]
    fn create_resolves_match_type_and_rejects_bo3_at_pod_arity() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();

        let req = |arity: MatchArity, bracket, match_type| CreateTournamentRequest {
            name: "T".to_string(),
            arity,
            scoring: ScoringPolicy::default_for_arity(arity),
            bracket,
            total_rounds: None,
            plus_rounds: None,
            format: None,
            match_type,
        };

        // Omitted → Bo3 head-to-head (unchanged from before this feature).
        mgr.create_tournament(
            "HH",
            req(MatchArity::HEAD_TO_HEAD, BracketShape::Swiss, None),
            &env,
        )
        .expect("hh");
        assert_eq!(mgr.get("HH").expect("hh").match_type, MatchType::Bo3);

        // Explicit head-to-head Bo1 single-elimination bracket.
        mgr.create_tournament(
            "SE",
            req(
                MatchArity::HEAD_TO_HEAD,
                BracketShape::SingleElimination,
                Some(MatchType::Bo1),
            ),
            &env,
        )
        .expect("single-game SE");
        assert_eq!(mgr.get("SE").expect("se").match_type, MatchType::Bo1);

        // Omitted → Bo1 for a pod.
        mgr.create_tournament(
            "POD",
            req(MatchArity::COMMANDER_POD, BracketShape::Swiss, None),
            &env,
        )
        .expect("pod");
        assert_eq!(mgr.get("POD").expect("pod").match_type, MatchType::Bo1);

        // Explicit Bo3 at pod arity is a hard rejection.
        let err = mgr
            .create_tournament(
                "BAD",
                req(
                    MatchArity::COMMANDER_POD,
                    BracketShape::Swiss,
                    Some(MatchType::Bo3),
                ),
                &env,
            )
            .expect_err("Bo3 at pod arity is rejected");
        assert!(err.contains("head-to-head only"), "{err}");
    }

    /// The three resolution tiers, at the one point where they can disagree.
    /// The organizer's override outranks a latched default exactly as it
    /// outranks a live one, and an event created with an override latches
    /// nothing: there is no computed default in play to freeze.
    #[test]
    fn total_rounds_resolves_override_then_latched_then_live() {
        let env = FakeEnv::new();

        let mut mgr = swiss(9, 2, &env);
        {
            let meta = mgr.get("T").expect("t");
            assert_eq!(
                meta.resolved_total_rounds, None,
                "nothing is scheduled before round 1"
            );
            assert_eq!(meta.total_rounds(), 4, "so the default resolves live");
        }
        mgr.generate_pairings("T", &env).expect("round 1");
        assert_eq!(mgr.get("T").expect("t").resolved_total_rounds, Some(4));

        mgr.meta_mut("T").expect("t").total_rounds_override = Some(11);
        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.total_rounds(), 11, "the override wins outright");
        assert_eq!(
            meta.resolved_total_rounds,
            Some(4),
            "and leaves the latched default untouched underneath it"
        );

        let mut capped = swiss_capped(9, 2, 2, &env);
        capped.generate_pairings("T", &env).expect("round 1");
        let meta = capped.get("T").expect("t");
        assert_eq!(
            meta.resolved_total_rounds, None,
            "an overridden event has no computed default to latch"
        );
        assert_eq!(meta.total_rounds(), 2);
    }

    /// Completing is terminal, so it may not freeze a tournament around a
    /// pairing that could then never be reported.
    #[test]
    fn complete_tournament_rejects_an_unfinished_round() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let pending = mgr.get("T").expect("t").pairings[0].id;

        let err = mgr
            .complete_tournament("T", &env)
            .expect_err("a pending pairing blocks completion");
        assert!(err.contains(&pending.to_string()), "{err}");
        assert_eq!(
            mgr.get("T").expect("t").status,
            TournamentStatus::InProgress,
            "the rejected call left the tournament running"
        );
        // Still running means the pairing is still reportable — the exact
        // property a premature `Completed` would have destroyed.
        report_all_pending(&mut mgr, "T", &env);
        mgr.complete_tournament("T", &env).expect("complete");
        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.status, TournamentStatus::Completed);
        // Deliberately no `current_round >= total_rounds()` gate: ending an
        // event early, once the current round is settled, is the organizer's
        // call (see `complete_tournament`).
        assert!(meta.current_round < meta.total_rounds());
    }

    // -- unit 11: expiry --------------------------------------------------------

    #[test]
    fn expiry_registration_300s() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        create(
            &mut mgr,
            "T",
            MatchArity::HEAD_TO_HEAD,
            BracketShape::Swiss,
            &env,
        );

        env.advance_secs(REGISTRATION_TIMEOUT_SECS);
        assert!(mgr.check_expired(&env).is_empty(), "exactly at the window");
        assert_eq!(mgr.len(), 1);

        env.advance_secs(1);
        assert_eq!(
            mgr.check_expired(&env),
            vec![TournamentExpiryEvent::Deleted("T".to_string())]
        );
        assert!(mgr.is_empty());
    }

    #[test]
    fn expiry_inprogress_untouched_under_7d() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");

        // A real multi-day gap between rounds must not be reaped.
        env.advance_secs(IN_PROGRESS_ABANDON_SECS - 60);
        assert!(mgr.check_expired(&env).is_empty());
        assert_eq!(
            mgr.get("T").expect("t").status,
            TournamentStatus::InProgress
        );
        // The 300-second registration window does not apply once started.
        assert!(mgr.get("T").expect("t").pairings.len() == 2);
    }

    #[test]
    fn expiry_inprogress_abandoned_over_7d() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        let pairings_before = mgr.get("T").expect("t").pairings.clone();

        env.advance_secs(IN_PROGRESS_ABANDON_SECS + 1);
        assert_eq!(
            mgr.check_expired(&env),
            vec![TournamentExpiryEvent::Abandoned("T".to_string())]
        );
        let meta = mgr.get("T").expect("t");
        assert_eq!(meta.status, TournamentStatus::Abandoned);
        assert_eq!(meta.pairings, pairings_before, "history is preserved");
        assert_eq!(meta.last_activity_at, env.now_ms() / 1000);
        // Terminal: mutations are refused.
        assert!(mgr.generate_pairings("T", &env).is_err());
        assert!(mgr.drop_player("T", &key(0), &env).is_err());
    }

    #[test]
    fn expiry_terminal_retention_30d() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1");
        report_all_pending(&mut mgr, "T", &env);
        mgr.complete_tournament("T", &env).expect("complete");
        assert_eq!(mgr.get("T").expect("t").status, TournamentStatus::Completed);

        // Exactly at the boundary is retained (off-by-one guard).
        env.advance_secs(TERMINAL_RETENTION_SECS);
        assert!(mgr.check_expired(&env).is_empty());
        assert_eq!(mgr.len(), 1);

        env.advance_secs(1);
        assert_eq!(
            mgr.check_expired(&env),
            vec![TournamentExpiryEvent::Deleted("T".to_string())]
        );
        assert!(mgr.is_empty());

        // An abandoned tournament is retained on the same clock, measured
        // from the moment it was abandoned rather than from its last round.
        let env2 = FakeEnv::new();
        let mut abandoned = swiss(4, 2, &env2);
        abandoned.generate_pairings("T", &env2).expect("round 1");
        env2.advance_secs(IN_PROGRESS_ABANDON_SECS + 1);
        assert_eq!(abandoned.check_expired(&env2).len(), 1);
        env2.advance_secs(TERMINAL_RETENTION_SECS);
        assert!(abandoned.check_expired(&env2).is_empty());
        env2.advance_secs(1);
        assert_eq!(
            abandoned.check_expired(&env2),
            vec![TournamentExpiryEvent::Deleted("T".to_string())]
        );
    }

    /// Verification Matrix row 11's hostile fixture: one tournament in EACH
    /// of the four [`TournamentStatus`] variants. `iter()` must yield all
    /// four — proving no status filtering leaked into the accessor, since
    /// filtering (if any) is a caller's job.
    #[test]
    fn iter_yields_every_tournament_regardless_of_status() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();

        // Registration: created, nobody paired.
        create(&mut mgr, "REG", arity(2), BracketShape::Swiss, &env);

        // InProgress: round 1 paired.
        create(&mut mgr, "RUN", arity(2), BracketShape::Swiss, &env);
        join_n(&mut mgr, "RUN", 4, &env);
        mgr.generate_pairings("RUN", &env).expect("round 1");

        // Completed: every pairing resolved, then frozen by the organizer.
        create(&mut mgr, "DONE", arity(2), BracketShape::Swiss, &env);
        join_n(&mut mgr, "DONE", 2, &env);
        mgr.generate_pairings("DONE", &env).expect("round 1");
        let pairing_id = mgr.get("DONE").expect("done").pairings[0].id;
        mgr.report_result(
            "DONE",
            pairing_id,
            PodOutcome::Decisive {
                winner: key(0),
                game_wins: [(key(0), 2u8), (key(1), 0u8)].into_iter().collect(),
            },
            &env,
        )
        .expect("report");
        mgr.complete_tournament("DONE", &env).expect("complete");

        // Abandoned: reached only through the 7-day inactivity transition.
        create(&mut mgr, "GONE", arity(2), BracketShape::Swiss, &env);
        join_n(&mut mgr, "GONE", 4, &env);
        mgr.generate_pairings("GONE", &env).expect("round 1");

        let statuses: Vec<TournamentStatus> = ["REG", "RUN", "DONE", "GONE"]
            .iter()
            .map(|c| mgr.get(c).expect("present").status)
            .collect();
        assert_eq!(
            statuses,
            vec![
                TournamentStatus::Registration,
                TournamentStatus::InProgress,
                TournamentStatus::Completed,
                TournamentStatus::InProgress,
            ],
            "fixture precondition: the four records are in the intended states"
        );

        // Push "GONE" (and only it) into Abandoned. "RUN" is kept alive by a
        // fresh activity stamp so the sweep cannot abandon it too, and "REG"
        // would be deleted outright, so it is re-created after the sweep.
        // "DONE" survives untouched: 7 days is well inside the 30-day terminal
        // retention window, which is what leaves all FOUR statuses present at
        // once for the assertion below.
        env.advance_secs(IN_PROGRESS_ABANDON_SECS + 1);
        // A `const` block: both operands are constants, so the fixture's
        // premise is decidable at compile time and a retention window that
        // shrank below the abandonment window should fail the BUILD rather
        // than wait for someone to run this test. Same idiom as
        // `protocol.rs`'s floor-versus-version guard.
        const {
            assert!(
                IN_PROGRESS_ABANDON_SECS + 1 < TERMINAL_RETENTION_SECS,
                "this fixture needs the terminal window to outlast the abandonment one, \
                 so the Completed record survives the sweep that abandons GONE"
            )
        };
        mgr.report_result(
            "RUN",
            mgr.get("RUN").expect("run").pairings[0].id,
            PodOutcome::Draw,
            &env,
        )
        .expect("keep RUN active");
        let events = mgr.check_expired(&env);
        assert!(events.contains(&TournamentExpiryEvent::Abandoned("GONE".to_string())));
        create(&mut mgr, "REG", arity(2), BracketShape::Swiss, &env);

        let mut seen: Vec<(&str, TournamentStatus)> =
            mgr.iter().map(|m| (m.code.as_str(), m.status)).collect();
        seen.sort_by_key(|(code, _)| *code);

        assert_eq!(
            seen,
            vec![
                ("DONE", TournamentStatus::Completed),
                ("GONE", TournamentStatus::Abandoned),
                ("REG", TournamentStatus::Registration),
                ("RUN", TournamentStatus::InProgress),
            ],
            "iter() must yield every held tournament, in every status"
        );
        assert_eq!(
            mgr.iter().count(),
            mgr.len(),
            "iter() yields each tournament exactly once"
        );
    }

    /// The empty case: a fresh manager's `iter()` yields nothing rather than
    /// panicking or special-casing.
    #[test]
    fn iter_on_an_empty_manager_yields_nothing() {
        let mgr = TournamentManager::new();
        assert_eq!(mgr.iter().count(), 0);
        assert!(mgr.iter().next().is_none());
    }

    // -- unit: broker-owned action legality (V1, V2, V3) --------------------

    /// A tournament in `status`, with one unresolved round-1 pairing, built
    /// without going through the manager so every lifecycle status — including
    /// the two terminal ones — is reachable directly.
    fn meta_in(status: TournamentStatus) -> TournamentMeta {
        TournamentMeta {
            code: "T".to_string(),
            name: "Test Event".to_string(),
            organizer_token: TournamentCredential::from_parts("org", FIXTURE_EXPIRY_MS),
            arity: MatchArity::HEAD_TO_HEAD,
            scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
            bracket: BracketShape::Swiss,
            total_rounds_override: None,
            resolved_total_rounds: Some(3),
            plus_rounds: None,
            format: None,
            match_type: MatchType::Bo3,
            current_round: 1,
            status,
            players: undropped(&["a", "b"]),
            pairings: vec![head_to_head_pairing("a", "b")],
            hosted: BTreeMap::new(),
            created_at: 1_000,
            last_activity_at: 1_000,
        }
    }

    /// V1. `open_actions` is the wire's answer to "which tournament-scoped
    /// gated actions would be admitted", and it must answer differently for
    /// every lifecycle status rather than collapsing to one shape.
    ///
    /// The `InProgress` row is the positive control: without it, an
    /// implementation that returned the empty set unconditionally would satisfy
    /// both terminal rows and look correct.
    #[test]
    fn open_actions_answers_per_lifecycle_status() {
        use TournamentAction::*;

        // Positive control — the mid-event case, where all three are open.
        assert_eq!(
            meta_in(TournamentStatus::InProgress).open_actions(),
            BTreeSet::from([StartRound, EndTournament, Drop]),
        );

        // Registration withholds `EndTournament` only: there is nothing to
        // complete before a round has been paired.
        assert_eq!(
            meta_in(TournamentStatus::Registration).open_actions(),
            BTreeSet::from([StartRound, Drop]),
        );

        // Both terminal statuses admit nothing. `Abandoned` is the hostile row:
        // it is reached by the reaper rather than by an organizer, so an
        // implementation that only special-cased `Completed` would pass every
        // other assertion here.
        assert!(meta_in(TournamentStatus::Completed)
            .open_actions()
            .is_empty());
        assert!(meta_in(TournamentStatus::Abandoned)
            .open_actions()
            .is_empty());
    }

    /// V2. Every arm of [`ReportGate`], including the one that is easiest to
    /// get backwards.
    ///
    /// The `Reported(_)` row is the hostile case: an already-reported pairing
    /// is **`Open`**, not refused, because re-reporting is how a mis-entered
    /// result is corrected. An implementation that read "has an outcome" as
    /// "closed" would pass the `Bye` and `Forfeit` rows and silently make
    /// corrections impossible.
    #[test]
    fn report_gate_answers_every_arm_and_reporting_twice_stays_open() {
        let running = meta_in(TournamentStatus::InProgress);

        let unresolved = head_to_head_pairing("a", "b");
        assert_eq!(running.report_gate(&unresolved), ReportGate::Open);

        let mut reported = head_to_head_pairing("a", "b");
        reported.outcome = Some(PairingOutcome::Reported(PodOutcome::Draw));
        assert_eq!(
            running.report_gate(&reported),
            ReportGate::Open,
            "re-reporting is a correction, not a refusal"
        );

        let mut bye = head_to_head_pairing("a", "b");
        bye.outcome = Some(PairingOutcome::Bye);
        assert_eq!(running.report_gate(&bye), ReportGate::Bye);

        let mut forfeit = head_to_head_pairing("a", "b");
        forfeit.outcome = Some(PairingOutcome::Forfeit {
            winner: "a".to_string(),
        });
        assert_eq!(running.report_gate(&forfeit), ReportGate::Forfeit);

        // The status conjunct outranks the outcome one: a pairing that would
        // otherwise be `Open` is refused once the event is terminal.
        for status in [TournamentStatus::Completed, TournamentStatus::Abandoned] {
            assert_eq!(
                meta_in(status).report_gate(&unresolved),
                ReportGate::TournamentNotRunning,
            );
        }
    }

    /// V3, manager half. The value the wire carries and the refusal a handler
    /// produces come from the same authority, so they cannot disagree about
    /// the conjuncts `open_actions` owns.
    ///
    /// The equivalence asserted is deliberately about the LIFECYCLE refusal,
    /// not about success: `open_actions` scopes itself to the conjuncts that
    /// are viewer- and pairing-independent, and each handler keeps its own
    /// transient guards (an unresolved pairing, the round ceiling) which it
    /// re-checks itself. So the contract is: withheld ⇔ the handler produces
    /// the lifecycle refusal. A handler that admitted an action the wire
    /// withheld, or that produced a lifecycle refusal for an action the wire
    /// advertised, breaks it in either direction.
    ///
    /// Every status is walked, and `InProgress` is the reach-guard: without
    /// it, a handler that always produced the lifecycle refusal would satisfy
    /// every other row.
    #[test]
    fn the_handler_guards_refuse_exactly_what_open_actions_withholds() {
        /// The two lifecycle refusals `open_actions` owns, and nothing else.
        /// `generate_pairings`'s "cannot pair round N" and
        /// `complete_tournament`'s unresolved-pairing message are transient
        /// guards the handlers keep for themselves, so they must NOT count.
        fn is_lifecycle_refusal(result: &Result<impl std::fmt::Debug, String>) -> bool {
            match result {
                Ok(_) => false,
                Err(reason) => {
                    reason.contains("no longer running")
                        || reason.contains("already finished")
                        || reason.contains("has not started")
                }
            }
        }

        for status in [
            TournamentStatus::Registration,
            TournamentStatus::InProgress,
            TournamentStatus::Completed,
            TournamentStatus::Abandoned,
        ] {
            let env = FakeEnv::new();
            let mut mgr = swiss(4, 2, &env);
            if status != TournamentStatus::Registration {
                // Reach the non-registration statuses through the real path, so
                // the fixture is a tournament that has actually paired a round.
                mgr.generate_pairings("T", &env).expect("round 1 pairs");
            }
            mgr.meta_mut("T").expect("event").status = status;

            // `open_actions` is re-read immediately before each dispatch. A
            // successful action can itself move the status (pairing round 1
            // leaves `Registration`), so a single snapshot taken up front would
            // compare the second and third handlers against a value that is no
            // longer what the wire would carry.
            let open = mgr.get("T").expect("event").open_actions();
            let started = mgr.generate_pairings("T", &env);
            assert_eq!(
                is_lifecycle_refusal(&started),
                !open.contains(&TournamentAction::StartRound),
                "StartRound: wire said {open:?} at {status:?}, handler said {started:?}"
            );

            let open = mgr.get("T").expect("event").open_actions();
            let dropped = mgr.drop_player("T", "p00", &env);
            assert_eq!(
                is_lifecycle_refusal(&dropped),
                !open.contains(&TournamentAction::Drop),
                "Drop: wire said {open:?} at {status:?}, handler said {dropped:?}"
            );

            let open = mgr.get("T").expect("event").open_actions();
            let ended = mgr.complete_tournament("T", &env);
            assert_eq!(
                is_lifecycle_refusal(&ended),
                !open.contains(&TournamentAction::EndTournament),
                "EndTournament: wire said {open:?} at {status:?}, handler said {ended:?}"
            );
        }
    }

    /// V3, hostile row. A view is read, the tournament goes terminal, and the
    /// dispatch arrives afterwards holding the stale `open_actions` the client
    /// was shown. The handler must still refuse: the wire value is an
    /// affordance hint, never the authority.
    #[test]
    fn a_stale_open_actions_from_before_a_terminal_transition_still_refuses() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        mgr.generate_pairings("T", &env).expect("round 1 pairs");

        // What the client was shown.
        let shown = mgr.get("T").expect("event").open_actions();
        assert!(shown.contains(&TournamentAction::StartRound));
        assert!(shown.contains(&TournamentAction::Drop));

        // The event ends between the view and the dispatch.
        mgr.meta_mut("T").expect("event").status = TournamentStatus::Completed;

        for err in [
            mgr.generate_pairings("T", &env).unwrap_err(),
            mgr.drop_player("T", "p00", &env).unwrap_err(),
        ] {
            assert!(
                err.contains("no longer running"),
                "expected the terminal-status refusal, got: {err}"
            );
        }
    }

    /// `EndTournament` during `Registration` is refused, and refused with a
    /// message that says which end of the lifecycle it is. The two situations
    /// `open_actions` withholds this action for are opposite, so one message
    /// cannot describe both.
    #[test]
    fn completing_a_registration_is_refused_with_its_own_message() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);

        let err = mgr
            .complete_tournament("T", &env)
            .expect_err("an event that never paired a round has nothing to complete");
        assert!(
            err.contains("has not started"),
            "expected the not-started message, got: {err}"
        );

        // Reach-guard: the same call succeeds once a round exists and resolves,
        // so the refusal above is about the lifecycle and not about the
        // fixture being unusable.
        mgr.generate_pairings("T", &env).expect("round 1 pairs");
        let pairings: Vec<PairingId> = mgr
            .get("T")
            .expect("event")
            .pairings
            .iter()
            .map(|p| p.id)
            .collect();
        for id in pairings {
            let players = mgr
                .get("T")
                .expect("event")
                .pairing(id)
                .expect("p")
                .players
                .clone();
            mgr.report_result(
                "T",
                id,
                PodOutcome::Decisive {
                    winner: players[0].clone(),
                    game_wins: bo3(&players[0], 2, &players[1], 0),
                },
                &env,
            )
            .expect("report");
        }
        mgr.complete_tournament("T", &env)
            .expect("a fully-resolved in-progress event completes");
    }

    // -- unit: credentials (V10, V11) ---------------------------------------

    /// V10. The expiry boundary is EXCLUSIVE, stated once on
    /// [`TournamentCredential`]'s own doc comment and read from both sides
    /// here: the last accepted instant is `expires_at_ms - 1`.
    #[test]
    fn a_credential_is_refused_from_its_expiry_instant_onwards() {
        let env = FakeEnv::new();
        let (credential, minted) = TournamentCredential::mint(&env);
        assert_eq!(
            minted.expires_at_ms,
            env.now_ms() + TOURNAMENT_CREDENTIAL_TTL_MS,
            "the expiry is measured from the injected clock, not hardcoded"
        );

        // Positive control: one millisecond before expiry it is still accepted.
        assert!(credential.accepts(&minted.secret, minted.expires_at_ms - 1));
        assert_eq!(
            credential.verdict(&minted.secret, minted.expires_at_ms - 1),
            CredentialVerdict::Accepted
        );

        // The named instant is the FIRST refusal, not the last acceptance.
        assert!(!credential.accepts(&minted.secret, minted.expires_at_ms));
        assert_eq!(
            credential.verdict(&minted.secret, minted.expires_at_ms),
            CredentialVerdict::Expired
        );
        assert_eq!(
            credential.verdict(&minted.secret, minted.expires_at_ms + 1),
            CredentialVerdict::Expired
        );

        // A wrong secret is `Mismatch` and never `Expired`, at any instant —
        // the arm is reachable only by a caller who already presented the
        // stored secret, which is what makes telling them apart leak-free.
        assert_eq!(
            credential.verdict("not-the-secret", minted.expires_at_ms - 1),
            CredentialVerdict::Mismatch
        );
        assert_eq!(
            credential.verdict("not-the-secret", minted.expires_at_ms + 1),
            CredentialVerdict::Mismatch
        );
        // An empty presentation can never authorize anything.
        assert!(!credential.accepts("", env.now_ms()));
    }

    /// V10. Only the CURRENT secret authorizes an action. A rotated-away secret
    /// stops being accepted the instant it is superseded — there is no overlap
    /// window for actions; its sole residual power is an idempotent replay
    /// through `renew` (covered separately). The freshly minted secret
    /// authorizes in its place.
    #[test]
    fn a_rotated_away_secret_stops_authorizing_immediately() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        let original = mgr
            .create_tournament(
                "T",
                CreateTournamentRequest {
                    name: "Test Event".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");

        let rotated = mgr
            .renew_credential("T", TournamentRole::Organizer, &original.secret, "n1", &env)
            .expect("renew");

        let now = env.now_ms();
        assert!(
            now < original.expires_at_ms,
            "the fixture must still be inside the original TTL, or this proves nothing"
        );
        let stored = &mgr.get("T").expect("event").organizer_token;

        // The superseded secret no longer authorizes — instantly, not after any
        // window. `verdict` accepts the current secret alone.
        assert_eq!(
            stored.verdict(&original.secret, now),
            CredentialVerdict::Mismatch,
            "a superseded secret must not authorize an action, even for an instant"
        );
        // The freshly minted secret authorizes in its place.
        assert!(stored.accepts(&rotated.secret, now));
    }

    /// V11. Renewal from the CURRENT secret MINTS a NEW secret whose expiry is
    /// re-derived from the clock, and that new secret authorizes. An
    /// *already-expired* credential is refused — renewal recovers a live
    /// credential, it does not resurrect a dead one.
    #[test]
    fn renewal_rotates_both_roles_and_refuses_an_already_expired_credential() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        let org = mgr
            .create_tournament(
                "T",
                CreateTournamentRequest {
                    name: "Test Event".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");
        let player = mgr.join_tournament("T", "p00", "Ada", &env).expect("join");

        // The clock moves, so the new expiry is strictly later than the old —
        // which is what proves the expiry was re-derived rather than echoed.
        env.advance_secs(60);
        let now = env.now_ms();

        for (role, presented) in [
            (TournamentRole::Organizer, org.secret.clone()),
            (TournamentRole::Player, player.secret.clone()),
        ] {
            let fresh = mgr
                .renew_credential("T", role, &presented, "n1", &env)
                .expect("renew");
            assert_ne!(fresh.secret, presented, "renewal must mint a NEW secret");
            assert!(
                fresh.expires_at_ms > org.expires_at_ms,
                "the rotated expiry is measured from now, not echoed from the old one"
            );
            assert_eq!(fresh.expires_at_ms, now + TOURNAMENT_CREDENTIAL_TTL_MS);

            // The freshly returned (current) secret authorizes a further renewal.
            mgr.renew_credential("T", role, &fresh.secret, "n2", &env)
                .expect("the freshly returned secret still authorizes");
        }

        // Hostile: an already-expired credential cannot be renewed. Rotation
        // recovers a live credential; it is not a resurrection.
        env.advance_secs(TOURNAMENT_CREDENTIAL_TTL_MS / 1000 + 1);
        let stale = mgr
            .create_tournament(
                "U",
                CreateTournamentRequest {
                    name: "Stale".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");
        env.advance_secs(TOURNAMENT_CREDENTIAL_TTL_MS / 1000);
        let err = mgr
            .renew_credential("U", TournamentRole::Organizer, &stale.secret, "n1", &env)
            .expect_err("an expired credential cannot be renewed");
        assert!(
            err.contains("expired"),
            "expected the expiry message, got: {err}"
        );
    }

    /// V11, replay mechanics, at the type level. A mint from the current secret
    /// records the superseded secret + nonce; presenting that pair again REPLAYS
    /// the already-committed secret (no second mint), while a wrong/absent nonce
    /// or an unrelated secret is a `Mismatch`. This is the whole recovery-without-
    /// takeover contract, pinned independent of the manager.
    #[test]
    fn renew_mints_from_current_then_idempotently_replays_the_same_secret() {
        let env = FakeEnv::new();
        let (mut cred, first) = TournamentCredential::mint(&env);

        // Minting rotation from the current secret.
        let minted = match cred.renew(&first.secret, "nonce-1", &env) {
            RenewOutcome::Minted(m) => m,
            other => panic!("expected Minted, got {other:?}"),
        };
        assert_ne!(minted.secret, first.secret, "a mint produces a NEW secret");
        let now = env.now_ms();

        // The superseded secret no longer authorizes an action; the new one does.
        assert_eq!(
            cred.verdict(&first.secret, now),
            CredentialVerdict::Mismatch
        );
        assert_eq!(
            cred.verdict(&minted.secret, now),
            CredentialVerdict::Accepted
        );

        // REPLAY: the superseded secret + the SAME nonce returns the
        // already-committed secret, minting nothing.
        match cred.renew(&first.secret, "nonce-1", &env) {
            RenewOutcome::Replayed(m) => {
                assert_eq!(
                    m.secret, minted.secret,
                    "replay returns the committed secret, not a fresh one"
                );
                assert_eq!(m.expires_at_ms, minted.expires_at_ms);
            }
            other => panic!("expected Replayed, got {other:?}"),
        }
        // The current secret is unchanged by the replay.
        assert_eq!(
            cred.verdict(&minted.secret, now),
            CredentialVerdict::Accepted
        );

        // A superseded secret with a WRONG nonce can neither mint nor replay, and
        // an unrelated secret is a mismatch regardless of nonce.
        assert_eq!(
            cred.renew(&first.secret, "wrong-nonce", &env),
            RenewOutcome::Mismatch
        );
        assert_eq!(
            cred.renew("never-issued", "nonce-1", &env),
            RenewOutcome::Mismatch
        );
    }

    /// Maintainer [HIGH] #2: an EMPTY nonce must never be replayable. An
    /// omitted/`#[serde(default)]` nonce would otherwise record `(superseded, "")`
    /// and let anyone holding the superseded secret recover the new one by
    /// omitting the nonce. An empty-nonce rotation still mints, but records no
    /// replay record, and an empty nonce never replays.
    #[test]
    fn an_empty_nonce_mints_but_leaves_nothing_replayable() {
        let env = FakeEnv::new();
        let (mut cred, first) = TournamentCredential::mint(&env);

        // Minting with an EMPTY nonce succeeds (a nonce-less client can still
        // rotate) but must leave no replayable record.
        let minted = match cred.renew(&first.secret, "", &env) {
            RenewOutcome::Minted(m) => m,
            other => panic!("expected Minted, got {other:?}"),
        };
        let now = env.now_ms();

        // The superseded secret with an empty nonce CANNOT replay — this is the
        // takeover path the guard closes.
        assert_eq!(
            cred.renew(&first.secret, "", &env),
            RenewOutcome::Mismatch,
            "a superseded secret + empty nonce must not recover the new secret"
        );
        // Nor with any other nonce (no record was kept at all).
        assert_eq!(
            cred.renew(&first.secret, "guessed", &env),
            RenewOutcome::Mismatch
        );
        // The minted secret is the sole authority.
        assert_eq!(
            cred.verdict(&minted.secret, now),
            CredentialVerdict::Accepted
        );
        assert_eq!(
            cred.verdict(&first.secret, now),
            CredentialVerdict::Mismatch
        );
    }

    /// The regression the maintainer's [HIGH] asked for: an accepted overlap
    /// credential must NOT be able to mint or receive a fresh primary. After the
    /// owner rotates A→B, a holder of the stale A — presenting a fresh nonce, as a
    /// thief without the original rotation's nonce must — can neither mint a new
    /// credential nor obtain B. B stays authoritative, and the owner can still
    /// advance it. This is what the idempotent-replay redesign buys over the
    /// earlier bounded-overlap model, which permitted exactly this takeover.
    #[test]
    fn a_stolen_superseded_secret_cannot_take_over_the_authority() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        let created = mgr
            .create_tournament(
                "T",
                CreateTournamentRequest {
                    name: "Test Event".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");

        // Owner rotates A → B with nonce N1; the reply is received, so B is the
        // authority the owner holds. A is now a stale superseded secret.
        let a = created.secret;
        let b = mgr
            .renew_credential("T", TournamentRole::Organizer, &a, "N1", &env)
            .expect("owner rotates A -> B");
        let now = env.now_ms();
        assert!(mgr
            .get("T")
            .unwrap()
            .organizer_token
            .accepts(&b.secret, now));
        assert!(
            !mgr.get("T").unwrap().organizer_token.accepts(&a, now),
            "the superseded secret stops authorizing"
        );

        // Attacker holds only the stale A. With a FRESH nonce (they never had
        // N1) it can neither mint (A is not current) nor replay (nonce mismatch).
        let err = mgr
            .renew_credential("T", TournamentRole::Organizer, &a, "attacker-nonce", &env)
            .expect_err("a stale superseded secret with a fresh nonce cannot renew");
        assert!(
            err.contains("Invalid"),
            "expected an invalid-token refusal, got: {err}"
        );

        // B is untouched by the attempt, and the owner can still advance it —
        // proving the authority never moved to the attacker.
        assert!(mgr
            .get("T")
            .unwrap()
            .organizer_token
            .accepts(&b.secret, now));
        let c = mgr
            .renew_credential("T", TournamentRole::Organizer, &b.secret, "N2", &env)
            .expect("owner rotates B -> C");
        assert_ne!(c.secret, b.secret);
        assert!(mgr
            .get("T")
            .unwrap()
            .organizer_token
            .accepts(&c.secret, env.now_ms()));
    }

    /// The regression the #8782 review asked for, at the server layer: a renewal
    /// reply lost in transit must not strand the authority. The client retries
    /// the rotation with the SAME (now-superseded) secret and the SAME nonce, and
    /// the broker REPLAYS the already-committed secret rather than minting a
    /// second one — so the holder recovers the exact authority the server holds,
    /// with no fork and no strand. A retry with a different nonce is refused.
    #[test]
    fn a_lost_renewal_reply_is_recovered_by_replaying_the_same_nonce() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        let created = mgr
            .create_tournament(
                "T",
                CreateTournamentRequest {
                    name: "Test Event".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");
        let held = created.secret;

        // Renew: the server commits a new secret, but the reply is LOST — the
        // organizer never learns it and keeps holding `held` and its nonce `N`.
        env.advance_secs(60);
        let committed = mgr
            .renew_credential("T", TournamentRole::Organizer, &held, "N", &env)
            .expect("a live credential renews");

        // The retry with the SAME (held, N) REPLAYS the committed secret rather
        // than minting a second one — the holder recovers the real authority.
        let recovered = mgr
            .renew_credential("T", TournamentRole::Organizer, &held, "N", &env)
            .expect("the retry replays the committed secret");
        assert_eq!(
            recovered.secret, committed.secret,
            "replay recovers the SAME secret, not a fresh one"
        );
        assert_eq!(recovered.expires_at_ms, committed.expires_at_ms);
        assert!(mgr
            .get("T")
            .unwrap()
            .organizer_token
            .accepts(&recovered.secret, env.now_ms()));

        // A retry with a DIFFERENT nonce is refused: recovery is bound to the
        // client's own nonce, not to mere possession of the superseded secret.
        let err = mgr
            .renew_credential("T", TournamentRole::Organizer, &held, "other-nonce", &env)
            .expect_err("a different nonce cannot recover");
        assert!(
            err.contains("Invalid"),
            "expected an invalid-token refusal, got: {err}"
        );
    }

    /// The same replay recovery holds on the player path, which carries the
    /// extra owner-scan and drop guard the organizer path lacks: the scan
    /// attributes a superseded-secret + nonce retry to its owning entrant (a
    /// replay presents a secret `verdict` alone would call a mismatch), so a
    /// seated player whose renewal reply was lost recovers the committed secret.
    #[test]
    fn a_lost_renewal_reply_is_recovered_by_replay_on_the_player_path() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        let joined = mgr.join_tournament("T", "p99", "Zoe", &env).expect("join");
        let held = joined.secret;

        // Renewal commits, reply lost — the player keeps `held` and its nonce.
        env.advance_secs(60);
        let committed = mgr
            .renew_credential("T", TournamentRole::Player, &held, "N", &env)
            .expect("a seated player renews");

        // The retry with the same (held, N) replays the committed secret, and the
        // scan still resolves it to this entrant even though `held` is superseded.
        let recovered = mgr
            .renew_credential("T", TournamentRole::Player, &held, "N", &env)
            .expect("the retry replays the committed secret");
        assert_eq!(recovered.secret, committed.secret);
        let now = env.now_ms();
        assert!(mgr
            .get("T")
            .unwrap()
            .players
            .iter()
            .any(|p| p.player_token.accepts(&recovered.secret, now)));
    }

    /// A credential survives a realistic multi-day between-round gap. The former
    /// 12-hour TTL stranded an organizer who paired round 1 and returned the
    /// next day: the credential had lapsed, so authorization refused the action
    /// AND `renew_credential` refused the same expired credential — a live event
    /// unusable until the reaper abandoned it a week later. Tying the TTL to the
    /// abandon window fixes that by construction; this pins it against a
    /// regression back to a sub-gap TTL.
    #[test]
    fn credential_survives_a_realistic_between_round_gap() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        let org = mgr
            .create_tournament(
                "T",
                CreateTournamentRequest {
                    name: "Weekend Event".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");

        // A full day passes between rounds — far past the old 12h TTL, but well
        // under the 7-day window this event is allowed to idle for.
        env.advance_secs(24 * 60 * 60);
        let now = env.now_ms();

        assert!(
            mgr.get("T")
                .expect("event")
                .organizer_token
                .accepts(&org.secret, now),
            "a day-old credential must still authorize a live event's actions",
        );
        mgr.renew_credential("T", TournamentRole::Organizer, &org.secret, "n1", &env)
            .expect("a day-old credential must still be renewable");
    }

    /// A dropped entrant's credential stops authorizing everything, renewal
    /// included — otherwise rotation would be the one operation that outlived
    /// the drop.
    #[test]
    fn a_dropped_entrants_credential_cannot_be_renewed() {
        let env = FakeEnv::new();
        let mut mgr = swiss(4, 2, &env);
        let joined = mgr.join_tournament("T", "p99", "Zoe", &env).expect("join");

        // Reach-guard: it renews fine while the entrant is still seated.
        let fresh = mgr
            .renew_credential("T", TournamentRole::Player, &joined.secret, "n1", &env)
            .expect("a seated entrant may rotate");

        mgr.drop_player("T", "p99", &env).expect("drop");
        let err = mgr
            .renew_credential("T", TournamentRole::Player, &fresh.secret, "n2", &env)
            .expect_err("a dropped entrant may not rotate");
        assert!(
            err.contains("dropped"),
            "expected the dropped message, got: {err}"
        );
    }

    /// Rotation must not count as activity: a credential holder who has stopped
    /// participating would otherwise hold a lever against the staleness reaper.
    #[test]
    fn renewal_does_not_push_back_the_staleness_reaper() {
        let env = FakeEnv::new();
        let mut mgr = TournamentManager::new();
        let org = mgr
            .create_tournament(
                "T",
                CreateTournamentRequest {
                    name: "Test Event".to_string(),
                    arity: MatchArity::HEAD_TO_HEAD,
                    scoring: ScoringPolicy::default_for_arity(MatchArity::HEAD_TO_HEAD),
                    bracket: BracketShape::Swiss,
                    total_rounds: None,
                    plus_rounds: None,
                    format: None,
                    match_type: None,
                },
                &env,
            )
            .expect("create");
        let before = mgr.get("T").expect("event").last_activity_at;

        env.advance_secs(60);
        mgr.renew_credential("T", TournamentRole::Organizer, &org.secret, "n1", &env)
            .expect("renew");

        assert_eq!(
            mgr.get("T").expect("event").last_activity_at,
            before,
            "rotation replaces an authority; it is not participation"
        );
    }

    // -- unit: the numeric validators (V18) ---------------------------------

    /// V18. The two malformed numeric inputs a client's own parsing can round
    /// into something well-formed — `2.5` and `1e3` — are refused server-side,
    /// and the test records WHICH layer refuses each so a future reader does
    /// not have to re-derive it.
    ///
    /// `2.5` never reaches [`MatchArity::new`]: it is not an integer, so the
    /// `#[serde(try_from = "u8")]` deserializer refuses it first. `1e3` is
    /// `1000`, out of `u8` range, and is refused at the same boundary. The
    /// validator's own bounds are asserted separately below, so both layers of
    /// the refusal chain are pinned rather than one standing in for the other.
    #[test]
    fn the_wire_and_the_validators_together_refuse_malformed_numeric_input() {
        // The deserialization boundary. `MatchArity` is `try_from = "u8"`, so
        // a non-integer and an out-of-range integer are both refused here.
        assert!(serde_json::from_str::<MatchArity>("2.5").is_err());
        assert!(serde_json::from_str::<MatchArity>("1e3").is_err());
        // Positive control — a well-formed value on the same path is accepted,
        // so the two refusals above are not a parser that rejects everything.
        assert_eq!(
            serde_json::from_str::<MatchArity>("4").expect("4 is a valid arity"),
            MatchArity::COMMANDER_POD
        );

        // The same for scoring, whose fields are `u8` behind
        // `RawScoringPolicy`.
        assert!(serde_json::from_str::<ScoringPolicy>(
            r#"{"win_points":2.5,"draw_points":1,"loss_points":0}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ScoringPolicy>(
            r#"{"win_points":1e3,"draw_points":1,"loss_points":0}"#
        )
        .is_err());

        // The validator's own bounds, reached with in-range integers that get
        // past the deserializer.
        assert!(MatchArity::new(0).is_err());
        assert!(MatchArity::new(1).is_err());
        assert!(MatchArity::new(129).is_err());
        assert!(MatchArity::new(2).is_ok());
        assert!(MatchArity::new(128).is_ok());

        // Hostile, and the unchanged guard this fixture must not have loosened:
        // `win_points: 0` is still rejected, because it is the tiebreak floor's
        // denominator.
        assert!(ScoringPolicy::new(0, 1, 0).is_err());
        assert!(serde_json::from_str::<ScoringPolicy>(
            r#"{"win_points":0,"draw_points":1,"loss_points":0}"#
        )
        .is_err());
        assert!(ScoringPolicy::new(3, 1, 0).is_ok());
    }
}
