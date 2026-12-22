//! Stable sorting for lists off the hot paths.
//!
//! The standard library compiles its whole sort for every element type and
//! every comparison it is called with, some six kilobytes a call. The lists
//! sorted here are short and sorted once (formats, files, font tables,
//! footnotes), so they share one copy instead: the positions are sorted
//! through a comparison called by reference, then the items are moved into
//! place. The result is the one `slice::sort_by` gives, ties in their
//! original order.
//!
//! A sort inside a loop that runs per pixel, per block or per record should
//! call the standard library directly.

use std::cmp::Ordering;

/// Sorts `items` by `compare`, keeping equal items in their original order.
pub fn sort_by<T>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    if items.len() < 2 {
        return;
    }
    let order = {
        let view: &[T] = items;
        sorted_positions(view.len(), &mut |left, right| {
            compare(&view[left], &view[right])
        })
    };
    place(items, order);
}

/// Sorts `items` by the key `key` gives each, keeping equal keys in their
/// original order.
pub fn sort_by_key<T, K: Ord>(items: &mut [T], mut key: impl FnMut(&T) -> K) {
    sort_by(items, |left, right| key(left).cmp(&key(right)));
}

/// Sorts `items` in their natural order.
pub fn sort<T: Ord>(items: &mut [T]) {
    sort_by(items, T::cmp);
}

/// The positions `0..count` in the order `compare` puts them, equal ones
/// ascending. The one place the standard sort is compiled for this module.
#[inline(never)]
fn sorted_positions(count: usize, compare: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by(|left, right| compare(*left, *right));
    order
}

/// Moves the items so that the one that was at `order[position]` ends at
/// `position`, following each cycle of the permutation once.
fn place<T>(items: &mut [T], mut order: Vec<usize>) {
    for start in 0..items.len() {
        let mut position = start;
        loop {
            let source = order[position];
            order[position] = position;
            if source == start {
                break;
            }
            items.swap(position, source);
            position = source;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator, so the test needs no dependency.
    fn next(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[test]
    fn matches_the_standard_stable_sort() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        for length in 0..200 {
            let items: Vec<(u8, usize)> = (0..length)
                .map(|position| ((next(&mut state) % 7) as u8, position))
                .collect();
            let mut expected = items.clone();
            expected.sort_by_key(|item| item.0);
            let mut by_compare = items.clone();
            sort_by(&mut by_compare, |left, right| left.0.cmp(&right.0));
            assert_eq!(by_compare, expected);
            let mut by_key = items.clone();
            sort_by_key(&mut by_key, |item| item.0);
            assert_eq!(by_key, expected);
        }
    }

    #[test]
    fn sorts_owned_values_in_natural_order() {
        let mut names = vec!["pear".to_string(), "apple".to_string(), "fig".to_string()];
        sort(&mut names);
        assert_eq!(names, ["apple", "fig", "pear"]);
        let mut empty: Vec<String> = Vec::new();
        sort(&mut empty);
        assert!(empty.is_empty());
    }
}
