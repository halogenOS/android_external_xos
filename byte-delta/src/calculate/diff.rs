// SPDX-FileCopyrightText: The halogenOS Project
// SPDX-License-Identifier: GPL-3.0-only

//! The diff of two sequences: the start and the end that both share, then the longest run that
//! both share in the middle, and the same again on both sides of that run. A binary search over
//! the length compares rolling hashes of the windows of each length, so a region of `n` items
//! takes time in proportion to `n log n`, for bytes and lines alike.

use std::collections::HashMap;
use std::iter;
use std::ops::Range;

/// The modulus of the window hashes, the Mersenne prime 2^61 - 1. Two different windows of `len`
/// items share a hash about once in 2^61 / `len` windows.
const MODULUS: u64 = (1 << 61) - 1;

/// The base of the window hashes: the 64-bit FNV prime, a number below [`MODULUS`] that has no
/// structure in common with bytes or line numbers.
const BASE: u64 = 1_099_511_628_211;

/// A part of the diff of an old and a new sequence, in the order of both.
pub(super) enum Part {
    /// Items of the old sequence that the new one has at this place.
    Same { old: Range<usize> },
    /// Items of the old sequence that the new one replaces with the items of `new`. Either range
    /// may be empty, not both.
    Changed {
        old: Range<usize>,
        new: Range<usize>,
    },
}

/// A run that both sequences share: `len` items from `old` of the old one and from `new` of the
/// new one.
#[derive(Clone, Copy)]
struct SharedRun {
    old: usize,
    new: usize,
    len: usize,
}

/// The parts of the diff of `old` and `new`. A shared run in the middle of a changed region has at
/// least `shortest` items, a shared start or end of a region any number.
pub(super) fn diff<T: Copy + Eq + Into<u64>>(old: &[T], new: &[T], shortest: usize) -> Vec<Part> {
    let changed = |old: Range<usize>, new: Range<usize>| {
        (!old.is_empty() || !new.is_empty()).then_some(Part::Changed { old, new })
    };
    let mut parts = Vec::new();
    let (mut old_at, mut new_at) = (0, 0);
    for run in shared_runs(old, new, shortest) {
        parts.extend(changed(old_at..run.old, new_at..run.new));
        parts.push(Part::Same {
            old: run.old..run.old + run.len,
        });
        old_at = run.old + run.len;
        new_at = run.new + run.len;
    }
    parts.extend(changed(old_at..old.len(), new_at..new.len()));
    parts
}

/// The shared runs of the diff of `old` and `new`, in their order.
fn shared_runs<T: Copy + Eq + Into<u64>>(old: &[T], new: &[T], shortest: usize) -> Vec<SharedRun> {
    let mut runs = Vec::new();
    let mut regions = vec![(0..old.len(), 0..new.len())];
    while let Some((old_region, new_region)) = regions.pop() {
        let (old_items, new_items) = (&old[old_region.clone()], &new[new_region.clone()]);
        let start = run_len(old_items, new_items);
        let end = run_len_back(&old_items[start..], &new_items[start..]);
        let edges = [
            SharedRun {
                old: old_region.start,
                new: new_region.start,
                len: start,
            },
            SharedRun {
                old: old_region.end - end,
                new: new_region.end - end,
                len: end,
            },
        ];
        runs.extend(edges.into_iter().filter(|run| run.len > 0));
        let old_middle = old_region.start + start..old_region.end - end;
        let new_middle = new_region.start + start..new_region.end - end;
        let Some(middle) =
            longest_shared_run(&old[old_middle.clone()], &new[new_middle.clone()], shortest)
        else {
            continue;
        };
        let run = SharedRun {
            old: old_middle.start + middle.old,
            new: new_middle.start + middle.new,
            len: middle.len,
        };
        runs.push(run);
        regions.push((old_middle.start..run.old, new_middle.start..run.new));
        regions.push((
            run.old + run.len..old_middle.end,
            run.new + run.len..new_middle.end,
        ));
    }
    // The runs found in a region lie between the runs around it in both sequences, so their order
    // in the old sequence is their order in the new one.
    runs.sort_unstable_by_key(|run| run.old);
    runs
}

/// The longest run of at least `shortest` items that `old` and `new` share: the first one in `old`,
/// at its first place in `new`.
fn longest_shared_run<T: Copy + Eq + Into<u64>>(
    old: &[T],
    new: &[T],
    shortest: usize,
) -> Option<SharedRun> {
    // Every part of a shared run is shared too, so a binary search over the length finds the
    // longest. The lengths left to try are `low..high`.
    let (mut low, mut high) = (shortest, old.len().min(new.len()) + 1);
    let mut longest = None;
    while low < high {
        let len = low + (high - low) / 2;
        match first_shared_run(old, new, len) {
            Some(run) => {
                longest = Some(run);
                low = len + 1;
            }
            None => high = len,
        }
    }
    longest
}

/// The first window of `len` items of `old` that `new` has, at the first place of it in `new`.
/// Windows of the same hash are compared item by item. A window of `old` whose hash only the first
/// window of `new` with that hash shares is passed over, which loses a shared run about once in
/// 2^61 / `len` windows.
fn first_shared_run<T: Copy + Eq + Into<u64>>(
    old: &[T],
    new: &[T],
    len: usize,
) -> Option<SharedRun> {
    let mut first_places = HashMap::new();
    for (place, hash) in window_hashes(new, len).enumerate() {
        let _first_place = first_places.entry(hash).or_insert(place);
    }
    window_hashes(old, len).enumerate().find_map(|(at, hash)| {
        let place = *first_places.get(&hash)?;
        (old[at..at + len] == new[place..place + len]).then_some(SharedRun {
            old: at,
            new: place,
            len,
        })
    })
}

/// The polynomial hash of each window of `len` items of `items`, in order.
fn window_hashes<T: Copy + Into<u64>>(items: &[T], len: usize) -> impl Iterator<Item = u64> {
    let append = |hash: u64, item: T| (multiply(hash, BASE) + item.into()) % MODULUS;
    // The weight of the first item of a window once the item after the window is appended.
    let leaving_weight = (0..len).fold(1, |weight, _| multiply(weight, BASE));
    let first = items
        .get(..len)
        .map(|window| window.iter().fold(0, |hash, item| append(hash, *item)));
    first.into_iter().flat_map(move |first| {
        let next = items
            .iter()
            .zip(&items[len..])
            .scan(first, move |hash, (leaving, entering)| {
                let leaving = multiply((*leaving).into(), leaving_weight);
                *hash = (append(*hash, *entering) + MODULUS - leaving) % MODULUS;
                Some(*hash)
            });
        iter::once(first).chain(next)
    })
}

/// `a * b` modulo [`MODULUS`].
fn multiply(a: u64, b: u64) -> u64 {
    u64::try_from(u128::from(a) * u128::from(b) % u128::from(MODULUS))
        .expect("a remainder of the modulus fits in 64 bits")
}

/// The number of items at the start of `a` and `b` that are the same.
fn run_len<T: Eq>(a: &[T], b: &[T]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// The number of items at the end of `a` and `b` that are the same.
fn run_len_back<T: Eq>(a: &[T], b: &[T]) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
}
