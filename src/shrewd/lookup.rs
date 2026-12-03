//! The table the Dictionary encoding uses, while it is built, to find each value's index.

use std::hash::{BuildHasher, RandomState};

use super::sizes::splitmix64;

/// Marks an unused slot.
const EMPTY: u32 = u32::MAX;

/// The most values a table holds. Indices are stored as `u32` and `EMPTY` is `u32::MAX`, so
/// the largest index, `MAX_VALUES - 1`, is always distinct from `EMPTY`.
pub(crate) const MAX_VALUES: usize = u32::MAX as usize;

/// The fewest slots a table has: 4 KiB. With few distinct values, a small table makes
/// collisions likely, and then the probe loop's branches are hard to predict. Spreading the
/// values out costs little memory and keeps most lookups to one probe.
const MIN_SLOTS: usize = 1024;

/// Gives each distinct value an index, in the order the values are first seen.
///
/// The values are stored once, in `values`, which becomes the encoding's table of distinct
/// values. The hash table itself only holds `u32` indices into `values`, and at most half of
/// its slots are in use, so it costs 8 to 16 bytes per distinct value. A `HashMap<i64, usize>`
/// costs about 35. Filling more of the slots saves memory, but longer probe sequences made
/// `pack` slower than with a `HashMap`.
pub(crate) struct ValueIndex {
    values: Vec<i64>,
    slots: Vec<u32>,
    seed: u64,
    /// The most values `insert` adds; at most `MAX_VALUES`.
    limit: usize,
}

impl ValueIndex {
    /// Creates a table that holds `expected` values before it has to grow, and never more than
    /// `limit` values (capped at `MAX_VALUES`).
    pub(crate) fn with_capacity(expected: usize, limit: usize) -> Self {
        let limit = limit.min(MAX_VALUES);
        let expected = expected.min(limit);
        Self {
            values: Vec::with_capacity(expected),
            slots: vec![EMPTY; Self::slot_count(expected)],
            // A different seed for every table, so values chosen to collide (which would make
            // linear probing, and so `pack`, take quadratic time) cannot be prepared in advance.
            seed: RandomState::new().hash_one(0u64),
            limit,
        }
    }

    /// Enough slots for `values` values with half of the slots still free.
    fn slot_count(values: usize) -> usize {
        values.saturating_mul(2).max(MIN_SLOTS)
    }

    /// The slot where the search for `value` starts.
    #[inline]
    fn home(&self, value: i64) -> usize {
        // Maps the hash onto 0..len with a multiply instead of a division (Lemire's range
        // reduction), so the slot count does not have to be a power of two.
        let hash = splitmix64(value as u64 ^ self.seed);
        ((hash as u128 * self.slots.len() as u128) >> 64) as usize
    }

    #[inline]
    fn next(&self, slot: usize) -> usize {
        if slot + 1 == self.slots.len() {
            0
        } else {
            slot + 1
        }
    }

    /// Returns the index of `value`, adding `value` first if it is new. Returns `None` if
    /// `value` is new and the table already holds `limit` values; the table is then unchanged.
    ///
    /// The table only grows when a new value is about to be stored, so looking up an existing
    /// value never grows it, and neither does a value that the limit rejects.
    #[inline]
    pub(crate) fn insert(&mut self, value: i64) -> Option<u32> {
        let mut slot = self.home(value);
        loop {
            match self.slots[slot] {
                EMPTY => {
                    if self.values.len() >= self.limit {
                        return None;
                    }
                    if (self.values.len() + 1) * 2 > self.slots.len() {
                        self.grow();
                        // `value` is known to be new, so it goes in the first empty slot.
                        slot = self.home(value);
                        while self.slots[slot] != EMPTY {
                            slot = self.next(slot);
                        }
                    }
                    // `len < limit <= MAX_VALUES`, so the index fits and is never `EMPTY`.
                    let index = self.values.len() as u32;
                    self.values.push(value);
                    self.slots[slot] = index;
                    return Some(index);
                }
                index if self.values[index as usize] == value => return Some(index),
                _ => slot = self.next(slot),
            }
        }
    }

    /// Returns the index of `value`, or `None` if it was never inserted.
    #[cfg(test)]
    pub(crate) fn get(&self, value: i64) -> Option<u32> {
        let mut slot = self.home(value);
        loop {
            match self.slots[slot] {
                EMPTY => return None,
                index if self.values[index as usize] == value => return Some(index),
                _ => slot = self.next(slot),
            }
        }
    }

    /// The distinct values, each at its index.
    pub(crate) fn values(&self) -> &[i64] {
        &self.values
    }

    /// The number of distinct values inserted.
    pub(crate) fn len(&self) -> usize {
        self.values.len()
    }

    /// The distinct values, each at its index. The table is freed.
    pub(crate) fn into_values(self) -> Vec<i64> {
        let mut values = self.values;
        // `values` may have grown past what it holds; the encoding reports its length as its
        // memory use, so release the rest.
        values.shrink_to_fit();
        values
    }

    /// Rebuilds the slots with room for twice the current values.
    #[cold]
    fn grow(&mut self) {
        self.slots = vec![EMPTY; Self::slot_count(self.values.len().saturating_mul(2))];
        for (index, &value) in self.values.iter().enumerate() {
            let mut slot = self.home(value);
            while self.slots[slot] != EMPTY {
                slot = self.next(slot);
            }
            self.slots[slot] = index as u32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_indices_follow_first_appearance() {
        let mut index = ValueIndex::with_capacity(4, MAX_VALUES);
        let values = [7, -7, 7, i64::MIN, i64::MAX, -7, 0];
        let indices: Vec<u32> = values
            .iter()
            .map(|&value| index.insert(value).unwrap())
            .collect();
        assert_eq!(indices, [0, 1, 0, 2, 3, 1, 4]);
        assert_eq!(index.len(), 5);
        for (&value, &expected) in values.iter().zip(&indices) {
            assert_eq!(index.get(value), Some(expected));
        }
        assert_eq!(index.get(42), None);
        assert_eq!(index.into_values(), [7, -7, i64::MIN, i64::MAX, 0]);
    }

    #[test]
    fn test_growing_keeps_every_index() {
        // A capacity of 0 forces many rebuilds along the way.
        let mut index = ValueIndex::with_capacity(0, MAX_VALUES);
        let values: Vec<i64> = (0..100_000)
            .map(|x: i64| x.wrapping_mul(0x9E3779B97F4A7C15u64 as i64))
            .collect();
        for (expected, &value) in values.iter().enumerate() {
            assert_eq!(index.insert(value), Some(expected as u32));
        }
        for (expected, &value) in values.iter().enumerate() {
            assert_eq!(index.insert(value), Some(expected as u32), "re-insert");
            assert_eq!(index.get(value), Some(expected as u32));
        }
        assert!(
            index.slots.len() >= index.len() * 2,
            "more than half of the slots in use"
        );
        let table = index.into_values();
        assert_eq!(table.capacity(), table.len());
        assert_eq!(table, values);
    }

    #[test]
    fn test_empty_table() {
        let index = ValueIndex::with_capacity(0, MAX_VALUES);
        assert_eq!(index.get(0), None);
        assert_eq!(index.len(), 0);
        assert!(index.into_values().is_empty());
    }

    /// Fills a table with `MIN_SLOTS / 2` distinct values: exactly half of its slots.
    fn half_full(limit: usize) -> (ValueIndex, Vec<i64>) {
        let mut index = ValueIndex::with_capacity(0, limit);
        assert_eq!(index.slots.len(), MIN_SLOTS);
        let values: Vec<i64> = (0..(MIN_SLOTS / 2) as i64).map(|x| x * 1_000_003).collect();
        for (expected, &value) in values.iter().enumerate() {
            assert_eq!(index.insert(value), Some(expected as u32));
        }
        assert_eq!(
            index.slots.len(),
            MIN_SLOTS,
            "grew before half of the slots were used"
        );
        (index, values)
    }

    #[test]
    fn test_existing_value_does_not_grow() {
        let (mut index, values) = half_full(MAX_VALUES);
        for (expected, &value) in values.iter().enumerate() {
            assert_eq!(index.insert(value), Some(expected as u32));
        }
        assert_eq!(index.slots.len(), MIN_SLOTS);
        assert_eq!(index.len(), values.len());

        // The next new value is the one that grows the table.
        assert_eq!(index.insert(-1), Some(values.len() as u32));
        assert_eq!(index.slots.len(), MIN_SLOTS * 2);
        for (expected, &value) in values.iter().enumerate() {
            assert_eq!(index.get(value), Some(expected as u32), "after growing");
        }
    }

    #[test]
    fn test_full_table_rejects_new_value_without_growing() {
        let limit = MIN_SLOTS / 2;
        let (mut index, values) = half_full(limit);
        assert_eq!(index.insert(-1), None);
        assert_eq!(index.slots.len(), MIN_SLOTS);
        assert_eq!(index.len(), limit);
        assert_eq!(index.get(-1), None);
        // Existing values are still found.
        for (expected, &value) in values.iter().enumerate() {
            assert_eq!(index.insert(value), Some(expected as u32));
        }
        assert_eq!(index.into_values(), values);
    }

    #[test]
    fn test_limit_below_capacity() {
        let mut index = ValueIndex::with_capacity(100, 3);
        assert_eq!(index.insert(10), Some(0));
        assert_eq!(index.insert(20), Some(1));
        assert_eq!(index.insert(30), Some(2));
        assert_eq!(index.insert(40), None);
        assert_eq!(index.insert(20), Some(1));
        assert_eq!(index.len(), 3);
    }

    #[test]
    fn test_zero_limit_rejects_everything() {
        let mut index = ValueIndex::with_capacity(0, 0);
        assert_eq!(index.insert(0), None);
        assert_eq!(index.len(), 0);
    }
}
