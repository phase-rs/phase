//! Compile-time stack-budget ceilings for the types that dominate a
//! `GameState` stack frame.
//!
//! Not a rules invariant — a stack-budget one. `phase-server` moves `GameState`
//! by value through the action + AI path, so inline size is multiplied by
//! every live slot. A
//! silent size regression there is an uncatchable guard-page abort in release,
//! not a catchable panic: `[profile.server-release]` is `panic = "unwind"`, and
//! unwinding cannot contain a stack overflow.
//!
//! `GameState`'s large maps are `im::HashMap` with structural sharing, so
//! `state.clone()` is already cheap on the *heap*. Nothing makes the inline
//! value cheap on a *stack frame* — that is what these ceilings bound.
//!
//! Ceilings are `measured.next_multiple_of(256) + 256` — one full 256 B bucket
//! of deliberate slack above the rounded measurement.
//!
//! The extra bucket is not laziness, it is calibration to the regression class.
//! What these asserts exist to catch is an inline `ResolvedAbility` (**5,264
//! B**) or a similar whole-struct field creeping back into a hot type; 256 B of
//! slack cannot hide anything in that class. What a zero-slack ceiling *does*
//! catch is an ordinary `Option<ObjectId>` on `PendingTrigger` — a struct that
//! is extended routinely — which would have tripped a build for an unrelated
//! author with no context for this file. Sized this way, the assert stays a
//! tripwire for layout regressions and stops being a tollbooth on normal work.
//!
//! Reproduce the measurement with an isolated target dir so a running Tilt keeps
//! the workspace cargo lock:
//!
//! ```text
//! CARGO_TARGET_DIR=/tmp/gs-size RUSTFLAGS="-Zprint-type-sizes" \
//!   cargo build -p phase-engine --lib \
//!   | grep 'print-type-size type: `types::game_state::GameState`:'
//! ```
//!
//! Measured on `nightly-2026-04-19` — `GameState` on x86_64-unknown-linux-gnu,
//! the other three rows on aarch64-apple-darwin (not re-measured):
//!
//! | Type | before boxing | after | ceiling |
//! |---|---:|---:|---:|
//! | `GameState` | 30,112 | 14,208 | 14,336 |
//! | `StackEntry` | 5,336 | 344 | 768 |
//! | `PendingCast` | 6,632 | 1,376 | 1,792 |
//! | `PendingTrigger` | 6,000 | 744 | 1,024 |
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc when #9248 (the activation
//! cost carrier) merged with the activation cost-reduction election: 13,840 B,
//! over the ceiling. Boxing `pending_mass_library_order_choice` (328 B inline,
//! populated only between the batches of one resolution) brought it to 13,520,
//! whose ceiling by the rule above is still 13,824.
//!
//! `GameState` re-measured on aarch64-apple-darwin (`nightly-2026-04-19`) at
//! 13,840 B once the turn-scoped block-history ledger
//! (`creature_blocked_attackers_this_turn`) and the added-phase bookkeeping
//! (`steps_started_this_turn`, `next_extra_phase_id`, `last_added_phase_ids`)
//! landed together; none of those fields is a large rarely-populated one, so
//! the ceiling moved to 13,840.next_multiple_of(256) + 256 = 14,336.
//! `GameState` now measures 14,208 B on x86_64-unknown-linux-gnu, under the
//! 14,336 ceiling.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc at 14,352 B when the
//! CR 614.12a pre-entry as-enters choice landed: two small boxed fields ? the
//! entry event's `enter_with_choices` (`Option<Box<EntryChoices>>`, which widens
//! every inline `ProposedEvent` by one pointer) and
//! `PendingReplacement::delivery_boundary` (then `Option<Box<ProposedEvent>>`,
//! now `Option<Box<ReplacementBoundary>>`; no new measurement implied). Both
//! are already boxed, so nothing large went inline; the ceiling moved to
//! 14,352.next_multiple_of(256) + 256 = 14,848.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc (`nightly-2026-04-19`) at
//! 15,072 B when the Horde stack merged: ~110 B of small Horde bookkeeping
//! (three `u32`s, three `Vec`s, a `usize`, a `u8`, an `im::Vector`, and an
//! already-boxed `pending_hero_event`) plus upstream's accumulated small fields
//! since the Horde base. No single large rarely-populated field went inline, so
//! the ceiling moves by the rule to
//! 15,072.next_multiple_of(256) + 256 = 15,360.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc at 14,864 B when the
//! scheme-support branch merged main's tracked-set member origins
//! (`tracked_set_member_origins`, an `im::HashMap`, 24 B inline) alongside
//! the branch's own named-label scratch (`named_label_this_resolution`,
//! `Option<String>`, 24 B inline): each side was green alone under 14,848,
//! and the union crossed it by 16 B. Neither field is a large
//! rarely-populated one — both are ordinary 24 B fields, and the origins
//! map is already heap-shared — so the ceiling moves to
//! 14,864.next_multiple_of(256) + 256 = 15,360.
//!
//! Base `GameState` on x86_64-pc-windows-msvc measured 14,336 B at
//! `nightly-2026-04-19`, exactly at the ceiling of that time. The attacked-player referent
//! work adds `attack_target: Option<AttackTarget>` to `ZoneChangeCombatStatus`
//! (7 -> 24 B, align 1 -> 8), so `TriggerSourceContext` grows by 16 B and so does
//! `WaitingFor::OpponentGuess`, its largest holder, which set the inline size of
//! `WaitingFor` at 1,760 B. `WaitingFor::OpponentGuess.owner` (an
//! `OpponentGuessOwner`, 1,656 B, populated only while an opponent guess is
//! pending) is boxed. On x86_64-pc-windows-msvc `GameState` then measures
//! 14,208 B, `WaitingFor` 1,632 B and `TriggerSourceContext` 1,496 B, with
//! `WaitingFor::NamedChoice` (1,631 B) the largest `WaitingFor` variant. The
//! boxing keeps `GameState` under the ceiling above. Boxing OpponentGuess.owner leaves NamedChoice and
//! ChooseOneOfBranch more than 200 B apart, so `WaitingFor` carries an intentional
//! `#[allow(clippy::large_enum_variant)]`; the GameState ceiling above is the bound.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc at 14,864 B when the
//! CR 603.10d control-change evidence tables (`control_change_captures`,
//! `control_change_observations`, and their two `u64` id counters) landed.
//! Both tables are empty outside a resolution, so they are lazily boxed
//! (`LazyBoxedMap`: unallocated while empty, so an empty clone allocates
//! nothing); `GameState` then measures 14,832 B, under the unchanged 14,848
//! ceiling.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc (`nightly-2026-04-19`) at
//! 14,928 B at the PR-9867/upstream merge (80 B over the old ceiling). The
//! union adds only small fields — two 48 B `HashMap`s (`combat_prevention_tally`,
//! `attacked_players_directly_this_turn`), a 24 B batch `Vec`, id/owner stamps,
//! and upstream's onset/ingress/policy markers — while the large paused-combat
//! record rides boxed (`Option<Box<PendingCombatLifelink>>`, 8 B inline).
//! `WaitingFor` grew 1,632 -> 1,672 B and `TriggerSourceContext` 1,496 ->
//! 1,536 B. Nothing large went inline, so the ceiling moves to
//! 14,928.next_multiple_of(256) + 256 = 15,360.
//!
//! `GameState` re-measured on x86_64-unknown-linux-gnu (`nightly-2026-04-19`) at
//! 14,896 B with the tracked-set member origins (`tracked_set_member_origins`,
//! 24 B), the loop-detection held window (8 B) and decision tally
//! (`loop_decision_tally`, 40 B) and the loop shortcut's rising ∞ axes
//! (`unbounded_rising`, 24 B); none of those fields is a large rarely-populated
//! one, so the ceiling is 14,896.next_multiple_of(256) + 256 = 15,360.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc (`nightly-2026-04-09`) at
//! 15,376 B when the Horde stack merged main through `bf584d6b`: the branch's
//! Horde bookkeeping (~110 B of small fields, already counted at 15,072 here)
//! unioned with main's new small fields since the merge base (`un_actions`,
//! the loop-detection held window, `players_who_flipped_coins_this_turn`, minus the
//! removed `unbounded_loop_enablers`). Each side holds under 15,360 alone —
//! the branch at 15,072 on this builder, main green in CI where this assert
//! runs on every 64-bit build — and the union crosses by 16 B. No single
//! large rarely-populated field went inline, so the ceiling moves by the rule
//! to 15,376.next_multiple_of(256) + 256 = 15,872.
//!
//! `GameState` re-measured on x86_64-unknown-linux-gnu (`nightly-2026-04-18`) at
//! 15,920 B when the two-phase damage batch merged main through `51b7fe41`: the
//! batch's execution-local ledger (`damage_batch_ledger`, 112 B inline, populated
//! only while a damage batch settles) unioned with main's small fields. Boxing the
//! ledger brought `GameState` to 15,808 B, under the unchanged 15,872 ceiling.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc (`nightly-2026-04-19`) at
//! 15,904 B when the layer pass's control-change working memory
//! (`layer_control_changes`, `announced_control_changes`, two 24 B `Vec`s)
//! met main's small fields since its base. Both lists are empty at every
//! action boundary, so they are lazily boxed (`LazyBoxedVec`, 8 B each);
//! `GameState` then measures 15,872 B, at the unchanged ceiling.
//!
//! `GameState` re-measured on aarch64-apple-darwin (`nightly-2026-04-19`) at
//! 15,904 B when the canonical library-placement branch merged main: its
//! `ProposedEvent::ZoneChange::library_placement` held a 96 B
//! `Option<LibraryPosition>` inline, making `ProposedEvent` 288 B (200 B with
//! the field boxed) and widening both `GameState` fields that hold one inline
//! (`pending_replacement`, `pending_liminal_entry_resume`). Only library moves
//! carry a placement, so the field is boxed (`Option<Box<LibraryPosition>>`);
//! `GameState` then measures 15,728 B, under the unchanged 15,872 ceiling.
//!
//! `GameState` re-measured on aarch64-apple-darwin (`nightly-2026-04-19`) at
//! 15,888 B when the counter-removal instruction-scope work (#10699) merged
//! main through `ed6fd9ae`. Main alone measures 15,824 B; the branch adds two
//! execution-local fields, `instruction_scopes` (`Vec<OpenInstruction>`, 24 B)
//! and `last_closed_instruction` (`Option<ClosedInstruction>`, 32 B), and the
//! union crosses 15,872 by 16 B. Neither field is a large rarely-populated
//! one: `zones::within_instruction` writes both on every instruction scope,
//! so boxing would put an allocation on that path. The ceiling moves by the
//! rule to 15,888.next_multiple_of(256) + 256 = 16,384.
//!
//! `GameState` re-measured on aarch64-apple-darwin (`nightly-2026-04-19`) at
//! 15,776 B when #10699 merged main through `e453af3d`, after the canonical
//! library-placement entry above boxed `library_placement`. That is under the
//! 16,384 ceiling, so the ceiling is unchanged.
//!
//! `GameState` measured on aarch64-apple-darwin (`nightly-2026-04-19`) at
//! 15,952 B when #10637's staged destroy and ChangeZone populations merged
//! main through `51b7fe41d9`: the branch's `staged_population_parent`
//! (`Option<StagedPopulationParent>`, 24 B) unioned with main's new fields
//! since the merge base, among them `pending_player_scope_choice`
//! (`Option<PendingPlayerScopeChoice>`, 56 B), `unsettled_entry_batch_events`,
//! `instruction_boundary_marks` and the two departed-activation ledgers (small
//! `Vec`s and heap-shared `im::HashMap`s). No single large
//! rarely-populated field went inline, so the ceiling moves by the rule to
//! 15,952.next_multiple_of(256) + 256 = 16,384.
//!
//! `GameState` re-measured on x86_64-unknown-linux-gnu (`nightly-2026-04-18`) at
//! 15,856 B when the two-phase damage batch merged main through `91639fdf`: the
//! branch's boxed `damage_batch_ledger` (8 B) and `damage_event_losses` unioned
//! with main's fields since the branch's last merge, and main's combat one-shot
//! application slot (`combat_one_shot_applications`, now the ledger's
//! `applications`) dropped. That is under the unchanged 16,384 ceiling.
//!
//! `GameState` re-measured on x86_64-unknown-linux-gnu while semantically porting
//! the as-enters dice/counters branch (72ae22642) onto main through da2af2bca5,
//! including canonical placement and component delivery (#10636), at 15,840 B.
//! Measured with the isolated `-Zprint-type-sizes` command above. The merged
//! parked-entry and pre-entry bookkeeping remains under the calibrated ceiling:
//! 15,840.next_multiple_of(256) + 256 = 16,384, so the ceiling is unchanged.
//!
//! `GameState` re-measured on x86_64-unknown-linux-gnu (`nightly-2026-04-19`) at
//! 15,936 B when the two-phase damage batch merged main through `206116c5`:
//! the branch's boxed `damage_batch_ledger` and `damage_event_losses` unioned
//! with the as-enters dice/counters bookkeeping (#10433) above. That is under
//! the unchanged 16,384 ceiling.
//!
//! `GameState` re-measured on x86_64-unknown-linux-gnu (`nightly-2026-04-19`) at
//! 15,952 B when the two-phase damage batch merged main through `f99eb633`:
//! main's boxed `pending_damage_post_counter` (#10016) unioned with the branch's
//! fields. That is under the unchanged 16,384 ceiling.
//!
//! #10637 contributes a 24 B staged parent witness to `GameState`; the batch
//! parking witness is synchronous and does not enlarge the saved state.
//! The staged parent's inline size fits within the existing bucket's slack;
//! keep the 16,384 ceiling.
//!
//! On x86_64-unknown-linux-gnu (`nightly-2026-11-19`), the merged
//! top-of-library permission branch measured 16,400 B. Its new look snapshot
//! and synchronous cast latch already occupy one pointer each. Boxing
//! `pending_library_search_delivery`, populated only during search delivery,
//! reduced its inline footprint from 72 B to 8 B and brought `GameState` to
//! 16,336 B under the existing 16,384 B ceiling.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc (`nightly-2026-04-19`) at
//! 16,416 B when the departed-trigger record (`departed_triggered_abilities`,
//! an `im::HashMap`, 32 B inline with alignment) landed for #10027: the branch
//! was green alone under 16,384 and the union crossed it by 32 B. The field is
//! not a large rarely-populated one — an ordinary heap-shared map exactly like
//! its `departed_stack_spells` / `departed_activated_abilities` siblings, which
//! the same rule admitted — so the ceiling moves to
//! 16,416.next_multiple_of(256) + 256 = 16,768.
//!
//! `GameState` re-measured on x86_64-pc-windows-msvc (`nightly-2026-11-18`) at
//! 16,416 B, with a const `size_of` probe, when the CR 508.5 removed-attacker
//! defender record landed: `CombatState::removed_attacker_defenders`, a 24 B
//! `Vec` held inline in `GameState::combat` and written whenever an attacking
//! creature is removed from combat, in place or by leaving the battlefield,
//! plus padding. It is not a large
//! rarely-populated struct, so the ceiling moves by the rule to
//! 16,416.next_multiple_of(256) + 256 = 16,896.
//!
//! With both records merged (`departed_triggered_abilities` and
//! `removed_attacker_defenders`), `GameState` re-measured on
//! x86_64-pc-windows-msvc (`nightly-2026-11-18`) at 16,432 B with a const
//! `size_of` probe; the rule keeps the ceiling at
//! 16,432.next_multiple_of(256) + 256 = 16,896.
//!
//! `GameState` measured on x86_64-unknown-linux-gnu (`nightly-2026-11-19`) at
//! 16,912 B, with a const `size_of` probe, when the resolving entry's stack
//! position and paid snapshot (`resolving_stack_metadata`, 128 B inline)
//! landed. It is set only while a popped stack entry resolves, from
//! `stack::resolve_top` to `stack::finish_resolving_stack_entry`, so it is
//! boxed; `GameState` then measures 16,784 B, under the unchanged 16,896
//! ceiling.
//!
//! With destruction provenance and main's die-roll tracking merged, x86_64 Linux
//! measured 16,912 B. Boxing the exile duration carried by a paused replacement
//! brought `PendingReplacement` from 784 to 608 B and `GameState` to 16,736 B.
//!
//! #11855 measured 16,912 B on x86_64-unknown-linux-gnu (`nightly-2026-04-19`,
//! merged with `main` at `e4aa894c7b`), over the ceiling. Boxing
//! `settled_discards_this_way` (populated only within one resolution) brought it
//! to 16,896 B.
//!
//! With the per-seat Pass turn records (`pass_turn_shortcuts`, a 24 B map) on
//! top of #11855, x86_64 Linux measured 16,912 B. Boxing
//! `active_departure_combat` (88 B inline, filled only while one member of a
//! simultaneous departure is delivered) brings it back under the ceiling.
//!
//! #12011 measured 16,928 B on x86_64-unknown-linux-gnu (`nightly-2026-11-18`,
//! merged with `main` at `88a3ddbe20`). Lazily boxing the staged library shuffle
//! capture stack and boxing the lexical replacement-destruction consult
//! brought `GameState` to 16,896 B, at the existing ceiling.
//!
//! With Toy Boat's boxed `say_payment` (8 B inline) merged alongside
//! `priority_passing_returns` (#12051), x86_64 Linux measured 16,912 B. Boxing
//! `pending_search_found_batch` (88 B inline, parked only across a search-found
//! replacement choice) brings it back under the 16,896 B ceiling (16,832 B).
//!
//! `GameState` overflowed 16,896 on x86_64-unknown-linux-gnu (CI E0080) when
//! #12036's `CombatState::declared_block_pairs` landed: a 24 B `Vec` written
//! on every block declaration and read in the validation hot loop. The base
//! was green in CI, so Linux measures in (16,896, 16,920], and the rule maps
//! that whole range to 17,152 + 256 = 17,408 (Windows measures 16,880 B with
//! a `size_of` probe). The field is an ordinary hot 24 B `Vec` exactly like
//! its `removed_attacker_defenders` sibling, which the same rule admitted —
//! not a large rarely-populated one — so the ceiling moves to 17,408.
//!
//! With the loop-shortcut fields merged with `main` at `7b2458c484` (16,848 B
//! there), x86_64 Linux measured 16,896 B with a const `size_of` probe, at the
//! ceiling. Boxing `taken_trigger_run` (72 B inline, set only by an accepted
//! shortcut take and cleared at a later priority window) brings it to 16,832 B.
//!
//! With #12011 merged with `main` at `cdfedca31a`, a `size_of::<GameState>()`
//! probe measured 16,800 B on x86_64-unknown-linux-gnu (nightly-2026-11-19).
//! The merged ceiling is 16,800.next_multiple_of(256) + 256 = 17,152 B.
//!
//! #12417's `staged_attack_declarations` and `cached_attack_target_support`
//! (8 B each) merged with `main` at `04783a642e` overflowed 17,152 on
//! x86_64-unknown-linux-gnu (CI E0080); aarch64-apple-darwin measured 17,152 B
//! (`nightly-2026-11-19`). Boxing `resolving_player_scope_tail` (120 B inline,
//! filled only while a player-scope continuation drains) brought the latter to
//! 17,040 B, under the unchanged ceiling.
//!
//! With the trigger-placement ledger (`trigger_placements`) merged with `main` at
//! `97308f553c`, a `size_of::<GameState>()` probe measured 17,104 B on
//! x86_64-unknown-linux-gnu (nightly-2026-11-19), so the ceiling moves to
//! 17,104.next_multiple_of(256) + 256 = 17,408 B.
//!
//! The local Undo's two runtime-only counters (`undo_window`, a `u64`, and
//! `priority_passes_recorded`, a `u32`) are paired with boxing
//! `pending_player_scope_reveal` (56 B inline, filled only while one
//! player-scoped hand reveal collects its selections), keeping `GameState`
//! under the 17,408 B ceiling.
//!
//! When one of these fires, re-run the measurement above and change the number
//! deliberately — do not widen a ceiling to make a build pass.
//!
//! 64-bit only: `wasm32` has a different layout and its own (smaller) budget.

#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::size_of;
    assert!(
        size_of::<crate::types::game_state::GameState>() <= 17_408,
        "GameState grew past its stack budget. It is moved by value through the \
         phase-server action + AI path, so an overrun is an uncatchable \
         guard-page abort, not a panic. Re-run the -Zprint-type-sizes command in \
         this file's module docs, find the field that grew, and box it if it is a \
         large rarely-populated one. Change this number only deliberately, with \
         the new measurement recorded in the table above — do not widen it to \
         make a build pass."
    );
    assert!(
        size_of::<crate::types::game_state::StackEntry>() <= 768,
        "StackEntry grew past its stack budget. Every live GameState carries a \
         Vec of these and the resolver moves them by value. Re-run the \
         -Zprint-type-sizes command in this file's module docs and record the new \
         measurement in the table above; if a whole ResolvedAbility-sized struct \
         went inline, box it instead of widening this number."
    );
    assert!(
        size_of::<crate::types::game_state::PendingCast>() <= 1_792,
        "PendingCast grew past its stack budget. It is threaded by value through \
         the cast cost-payment chain, so it is multiplied by call depth. Re-run \
         the -Zprint-type-sizes command in this file's module docs and record the \
         new measurement in the table above; box a large field rather than \
         widening this number."
    );
    assert!(
        size_of::<crate::game::triggers::PendingTrigger>() <= 1_024,
        "PendingTrigger grew past its stack budget. Re-run the \
         -Zprint-type-sizes command in this file's module docs and record the new \
         measurement in the table above. If you added an ordinary small field and \
         this still fired, the type has genuinely outgrown the bucket — raise it \
         one 256 B step with the new measurement, do not delete the assert."
    );
};
