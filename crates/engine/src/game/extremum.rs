//! CR 608.2h: the one authority for a greatest or least answered in game code. Each comparison
//! sets a thread-local flag, so a measured repetition knows an answer it recorded was a
//! comparison among candidates that may move.

// The authority is the only linted code that calls the std extremum methods unadmitted.
#![allow(clippy::disallowed_methods)]

use std::cell::Cell;
use std::cmp::Ordering;

thread_local! {
    static EXTREMUM_READ: Cell<bool> = const { Cell::new(false) };
}

fn note() {
    EXTREMUM_READ.set(true);
}

/// Runs `f` and returns whether it evaluated an extremum; an enclosing record keeps its own
/// reads.
pub fn record_extremum_reads<R>(f: impl FnOnce() -> R) -> (R, bool) {
    let outer = EXTREMUM_READ.replace(false);
    let produced = f();
    let read = EXTREMUM_READ.get();
    EXTREMUM_READ.set(outer || read);
    (produced, read)
}

/// Runs `f` and drops the extremum reads it makes.
pub(crate) fn without_extremum_reads<R>(f: impl FnOnce() -> R) -> R {
    let outer = EXTREMUM_READ.get();
    let produced = f();
    EXTREMUM_READ.set(outer);
    produced
}

pub fn greatest<T: Ord>(values: impl IntoIterator<Item = T>) -> Option<T> {
    note();
    values.into_iter().max()
}

pub fn least<T: Ord>(values: impl IntoIterator<Item = T>) -> Option<T> {
    note();
    values.into_iter().min()
}

pub fn greatest_by_key<T, K: Ord>(
    values: impl IntoIterator<Item = T>,
    key: impl FnMut(&T) -> K,
) -> Option<T> {
    note();
    values.into_iter().max_by_key(key)
}

pub fn least_by_key<T, K: Ord>(
    values: impl IntoIterator<Item = T>,
    key: impl FnMut(&T) -> K,
) -> Option<T> {
    note();
    values.into_iter().min_by_key(key)
}

pub fn greatest_by<T>(
    values: impl IntoIterator<Item = T>,
    compare: impl FnMut(&T, &T) -> Ordering,
) -> Option<T> {
    note();
    values.into_iter().max_by(compare)
}

pub fn least_by<T>(
    values: impl IntoIterator<Item = T>,
    compare: impl FnMut(&T, &T) -> Ordering,
) -> Option<T> {
    note();
    values.into_iter().min_by(compare)
}
