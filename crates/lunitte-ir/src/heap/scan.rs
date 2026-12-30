//! `sum`, `count` and `find` of a list of integers, as fast as Rust goes
//! through it.

use super::{Heap, Layout, index};
use crate::ir::Scan;

impl Heap {
    /// The answer of `op` about the list, `None` when a sum does not fit.
    #[must_use]
    pub fn scan(&self, op: Scan, list: u64, value: u64) -> Option<u64> {
        let len = self.len(list);
        if len == 0 {
            return Some(if op == Scan::Find { u64::MAX } else { 0 });
        }
        let data = self.data(list);
        let start = index(data) + 1;
        if matches!(self.layouts[self.layout(data) as usize], Layout::Bytes) {
            // Eight to a word, the last one padded with zeros.
            let words = &self.words[start..start + len.div_ceil(8)];
            let value = value as u8;
            let each = |one: fn(u8, u8) -> u64| {
                words
                    .iter()
                    .map(|w| w.to_le_bytes().map(|b| one(b, value)).iter().sum::<u64>())
                    .sum::<u64>()
            };
            return Some(match op {
                // No list is long enough for bytes to overflow. Padding adds 0.
                Scan::Sum | Scan::SignedSum => each(|b, _| u64::from(b)),
                Scan::Count => {
                    let padding = (words.len() * 8 - len) as u64;
                    each(|b, v| u64::from(b == v)) - if value == 0 { padding } else { 0 }
                }
                // What is found in the padding is not there.
                Scan::Find => words
                    .iter()
                    .enumerate()
                    .find_map(|(n, w)| {
                        let at = w.to_le_bytes().iter().position(|b| *b == value)?;
                        Some(n * 8 + at)
                    })
                    .filter(|at| *at < len)
                    .map_or(u64::MAX, |at| at as u64),
            });
        }
        let words = &self.words[start..start + len];
        match op {
            Scan::Sum => words.iter().try_fold(0_u64, |a, w| a.checked_add(*w)),
            Scan::SignedSum => words
                .iter()
                .try_fold(0_i64, |a, w| a.checked_add(w.cast_signed()))
                .map(i64::cast_unsigned),
            Scan::Count => Some(words.iter().map(|w| u64::from(*w == value)).sum()),
            Scan::Find => Some(
                words
                    .iter()
                    .position(|w| *w == value)
                    .map_or(u64::MAX, |at| at as u64),
            ),
        }
    }
}
