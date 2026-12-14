//! Saturating arithmetic primitives for engine math that would otherwise be
//! vulnerable to silent integer overflow.
//!
//! The MTG Comprehensive Rules do not bound a creature's power or toughness,
//! nor do they bound the size of a zone or counter stack. In practice, realistic
//! game values never exceed a few thousand, but hostile card interactions (a
//! `+X/+X` effect where X is `ObjectCount` of a huge list, or a counter-stacking
//! loop) can push raw `i32` arithmetic past `i32::MAX` and wrap to negative.
//! A wrapped toughness silently violates CR 613 (continuous-effect application
//! order) by producing wrong P/T values that CR 704.5f state-based actions then
//! act on — killing creatures that should live.
//!
//! All P/T math in the layer system and all `usize`/`u32` → `i32` conversions
//! in dynamic quantity resolution route through this module. Saturating
//! semantics are rules-correct: clamping to `i32::MAX` / `i32::MIN` preserves
//! the direction of the effect while preventing wrap, which is the only
//! outcome consistent with the CR's intent.
//!
//! Life readings that combine `i32` life values (a shared life total,
//! CR 810.4; the difference of two totals) are computed exactly in `i64`, or
//! as a `u32` magnitude via `abs_diff`, and converted back once here:
//! [`i64_to_i32_saturating`] for a signed reading, [`u32_to_i32_saturating`]
//! for a magnitude.
//!
//! Life totals saturate at the `i32` limits through `saturating_life_total`,
//! the one place a total is computed.

use std::cmp::Ordering;

/// Saturating add for power/toughness modifications in the layer system.
///
/// CR 613.3 / CR 613.4: Continuous effects in layers 7b/7c modify a
/// creature's P/T additively. This helper ensures the result of every such
/// modification is clamped into `i32` range rather than wrapping. See module
/// docs for why this is rules-correct.
#[inline]
pub fn saturating_pt_add(current: i32, delta: i32) -> i32 {
    current.saturating_add(delta)
}

/// Convert a `usize` count (hand size, graveyard size, zone length, filtered
/// object count, etc.) to `i32`, saturating at `i32::MAX` on overflow.
///
/// CR 107.1b: Numbers in Magic are integers. The engine represents them as
/// `i32`; when a dynamic quantity reference resolves from a collection's
/// `.len()`, the count must be clamped rather than wrapped so that downstream
/// arithmetic (P/T deltas, damage, counter counts) remains correct.
#[inline]
pub fn usize_to_i32_saturating(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Convert a `u32` counter value (a single counter stack or a sum across
/// counter types) to `i32`, saturating at `i32::MAX`.
///
/// CR 122.1: Counters are nonnegative integers. `GameObject::counters` stores
/// them as `u32`; when those values feed into `i32` quantity math they must
/// be clamped.
#[inline]
pub fn u32_to_i32_saturating(n: u32) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Convert an exact `i64` value (the sum of a Two-Headed Giant team's life
/// fields, CR 810.4) to `i32`, saturating at `i32::MIN` / `i32::MAX`.
///
/// CR 107.1b: a game value such as a life total may be negative, so the bottom
/// saturates as well as the top; saturation keeps the value's sign.
#[inline]
pub fn i64_to_i32_saturating(n: i64) -> i32 {
    match i32::try_from(n) {
        Ok(value) => value,
        Err(_) if n.is_negative() => i32::MIN,
        Err(_) => i32::MAX,
    }
}

/// Narrows a wide count to `u32`: a negative value floors at 0 and a value past `u32::MAX`
/// stops there.
pub(crate) fn i64_to_u32_saturating(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

/// CR 119.3: the total a life change of `delta` leaves from the exact total `current`. The
/// rules set no maximum; life is stored as `i32`, so the total stops at the limit it moves
/// toward. A total already past that limit (a shared total summed from several fields) is
/// left where it is, and a change never pulls a total back toward a limit.
pub(crate) fn saturating_life_total(current: i64, delta: i64) -> i64 {
    let moved = current.saturating_add(delta);
    match delta.cmp(&0) {
        Ordering::Greater => current.max(moved.min(i64::from(i32::MAX))),
        Ordering::Less => current.min(moved.max(i64::from(i32::MIN))),
        Ordering::Equal => current,
    }
}

/// Sum `i32` amounts (counters removed, damage dealt, life gained or lost by
/// one effect, the power of several creatures), saturating at `i32::MIN` /
/// `i32::MAX` instead of wrapping.
///
/// CR 107.1: The only numbers the Magic game uses are integers, and no rule
/// bounds them, so an aggregate of many large amounts (two permanents that
/// each lose 2^31 counters) can exceed `i32`. Saturating at the engine's
/// numeric limit keeps the direction of the total; it is not a rules cap.
///
/// CR 107.1b: an addend can be negative (a creature's power), so the amounts
/// are added exactly in `i64` and narrowed once. The result is the real total
/// whenever that total fits `i32`, in whatever order the addends arrive.
///
/// This is the sum for i32 readers; see `sum_exact_i64`.
#[inline]
pub fn sum_saturating_i32(amounts: impl IntoIterator<Item = i32>) -> i32 {
    i64_to_i32_saturating(sum_exact_i64(amounts))
}

/// CR 107.1: the exact sum of i32 amounts, for consumers wider than i32.
/// i64 holds any realistic count of i32 terms; the fold still saturates.
#[inline]
pub(crate) fn sum_exact_i64(amounts: impl IntoIterator<Item = i32>) -> i64 {
    amounts.into_iter().fold(0i64, |total, amount| {
        total.saturating_add(i64::from(amount))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pt_add_clamps_positive_overflow() {
        assert_eq!(saturating_pt_add(i32::MAX - 1, 10), i32::MAX);
        assert_eq!(saturating_pt_add(i32::MAX, 1), i32::MAX);
    }

    #[test]
    fn pt_add_clamps_negative_overflow() {
        assert_eq!(saturating_pt_add(i32::MIN + 1, -10), i32::MIN);
        assert_eq!(saturating_pt_add(i32::MIN, -1), i32::MIN);
    }

    #[test]
    fn pt_add_preserves_normal_math() {
        assert_eq!(saturating_pt_add(3, 4), 7);
        assert_eq!(saturating_pt_add(5, -8), -3);
    }

    #[test]
    fn usize_conversion_clamps() {
        assert_eq!(usize_to_i32_saturating(0), 0);
        assert_eq!(usize_to_i32_saturating(42), 42);
        assert_eq!(usize_to_i32_saturating(usize::MAX), i32::MAX);
        assert_eq!(usize_to_i32_saturating(i32::MAX as usize + 1), i32::MAX);
    }

    #[test]
    fn u32_conversion_clamps() {
        assert_eq!(u32_to_i32_saturating(0), 0);
        assert_eq!(u32_to_i32_saturating(1_000), 1_000);
        assert_eq!(u32_to_i32_saturating(u32::MAX), i32::MAX);
    }

    #[test]
    fn i64_to_i32_conversion_saturates_at_both_limits() {
        assert_eq!(i64_to_i32_saturating(0), 0);
        assert_eq!(i64_to_i32_saturating(-5), -5);
        assert_eq!(i64_to_i32_saturating(i64::from(i32::MAX)), i32::MAX);
        assert_eq!(i64_to_i32_saturating(i64::from(i32::MIN)), i32::MIN);
        assert_eq!(i64_to_i32_saturating(i64::from(i32::MAX) + 1), i32::MAX);
        assert_eq!(i64_to_i32_saturating(i64::from(i32::MIN) - 1), i32::MIN);
        assert_eq!(i64_to_i32_saturating(i64::MAX), i32::MAX);
        assert_eq!(i64_to_i32_saturating(i64::MIN), i32::MIN);
    }

    #[test]
    fn i64_to_u32_conversion_floors_negatives_and_saturates() {
        assert_eq!(i64_to_u32_saturating(0), 0);
        assert_eq!(i64_to_u32_saturating(-1), 0);
        assert_eq!(i64_to_u32_saturating(i64::MIN), 0);
        assert_eq!(i64_to_u32_saturating(4_294_967_294), 4_294_967_294);
        assert_eq!(i64_to_u32_saturating(i64::from(u32::MAX)), u32::MAX);
        assert_eq!(i64_to_u32_saturating(i64::from(u32::MAX) + 1), u32::MAX);
    }

    #[test]
    fn saturating_life_total_stops_at_the_limit_it_moves_toward() {
        let max = i64::from(i32::MAX);
        let min = i64::from(i32::MIN);
        let u32_max = i64::from(u32::MAX);
        assert_eq!(saturating_life_total(max - 1, 2), max);
        assert_eq!(saturating_life_total(min + 1, -2), min);
        assert_eq!(saturating_life_total(max, 1), max);
        assert_eq!(saturating_life_total(min, -1), min);
        assert_eq!(saturating_life_total(5, -8), -3);
        assert_eq!(saturating_life_total(min, u32_max), max);
        assert_eq!(saturating_life_total(max, -u32_max), min);

        // A current total outside `i32` is never pulled to the limit and
        // never moved against the change.
        assert_eq!(
            saturating_life_total(4_294_967_294, 1),
            4_294_967_294,
            "a gain never lowers a total already past the top"
        );
        assert_eq!(saturating_life_total(4_294_967_294, -1), 4_294_967_293);
        assert_eq!(saturating_life_total(-4_294_967_296, -1), -4_294_967_296);
        assert_eq!(
            saturating_life_total(4_000_000_000, -3_000_000_000),
            1_000_000_000
        );
        for current in [min - 1, min, -3, 0, 7, max, max + 1] {
            assert_eq!(saturating_life_total(current, 0), current);
        }
    }

    #[test]
    fn saturating_sum_preserves_normal_math() {
        assert_eq!(sum_saturating_i32(Vec::<i32>::new()), 0);
        assert_eq!(sum_saturating_i32([3, 4, -2]), 5);
    }

    #[test]
    fn saturating_sum_clamps_both_directions() {
        assert_eq!(sum_saturating_i32([i32::MAX, i32::MAX]), i32::MAX);
        assert_eq!(sum_saturating_i32([i32::MAX, 1, 1]), i32::MAX);
        assert_eq!(sum_saturating_i32([i32::MIN, -1]), i32::MIN);
        assert_eq!(sum_saturating_i32([-i32::MAX, -i32::MAX]), i32::MIN);
    }

    #[test]
    fn saturating_sum_is_the_real_total_when_it_fits() {
        // CR 107.1b: negative addends cancel exactly, in any order.
        assert_eq!(
            sum_saturating_i32([i32::MAX, i32::MAX, -i32::MAX]),
            i32::MAX
        );
        assert_eq!(
            sum_saturating_i32([-i32::MAX, i32::MAX, i32::MAX]),
            i32::MAX
        );
        assert_eq!(
            sum_saturating_i32([i32::MIN, i32::MIN, i32::MAX, i32::MAX, 5]),
            3
        );
    }

    #[test]
    fn sum_exact_i64_is_the_real_total_past_i32() {
        assert_eq!(sum_exact_i64([i32::MAX, i32::MAX]), 4_294_967_294);
        assert_eq!(sum_exact_i64([i32::MIN, i32::MIN]), -4_294_967_296);
        assert_eq!(sum_exact_i64(Vec::<i32>::new()), 0);
        assert_eq!(sum_exact_i64([3, -5]), -2);
    }
}
