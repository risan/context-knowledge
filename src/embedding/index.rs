use std::collections::{BinaryHeap, HashMap};

use jiff::Timestamp;

use crate::embedding::Embedding;
use crate::model::Status;

pub enum IndexChange {
    Upsert {
        id: String,
        scope: String,
        status: Status,
        valid_until: Option<Timestamp>,
        embedding: Embedding,
    },
    Remove(String),
}

pub struct VectorIndex {
    dims: usize,
    ids: Vec<String>,
    slots: HashMap<String, usize>,
    scopes: Vec<u32>,
    scope_names: Vec<String>,
    scope_ids: HashMap<String, u32>,
    statuses: Vec<Status>,
    valid_untils: Vec<Option<Timestamp>>,
    scales: Vec<f32>,
    values: Vec<i8>,
}

impl VectorIndex {
    pub fn new(dims: usize) -> VectorIndex {
        VectorIndex {
            dims,
            ids: Vec::new(),
            slots: HashMap::new(),
            scopes: Vec::new(),
            scope_names: Vec::new(),
            scope_ids: HashMap::new(),
            statuses: Vec::new(),
            valid_untils: Vec::new(),
            scales: Vec::new(),
            values: Vec::new(),
        }
    }

    pub fn upsert(
        &mut self,
        id: &str,
        scope: &str,
        status: Status,
        valid_until: Option<Timestamp>,
        embedding: &Embedding,
    ) {
        if embedding.values.len() != self.dims {
            return;
        }
        let scope = self.intern(scope);
        let slot = match self.slots.get(id) {
            Some(slot) => *slot,
            None => {
                let slot = self.ids.len();
                self.ids.push(id.to_string());
                self.slots.insert(id.to_string(), slot);
                self.scopes.push(scope);
                self.statuses.push(status);
                self.valid_untils.push(valid_until);
                self.scales.push(embedding.scale);
                self.values.extend_from_slice(&embedding.values);

                return;
            }
        };
        self.scopes[slot] = scope;
        self.statuses[slot] = status;
        self.valid_untils[slot] = valid_until;
        self.scales[slot] = embedding.scale;
        let start = slot * self.dims;
        self.values[start..start + self.dims].copy_from_slice(&embedding.values);
    }

    pub fn remove(&mut self, id: &str) {
        let Some(slot) = self.slots.remove(id) else {
            return;
        };
        let last = self.ids.len() - 1;
        if slot != last {
            self.ids.swap_remove(slot);
            self.scopes.swap_remove(slot);
            self.statuses.swap_remove(slot);
            self.valid_untils.swap_remove(slot);
            self.scales.swap_remove(slot);
            let last_start = last * self.dims;
            let slot_start = slot * self.dims;
            let moved: Vec<i8> = self.values[last_start..last_start + self.dims].to_vec();
            self.values[slot_start..slot_start + self.dims].copy_from_slice(&moved);
            self.values.truncate(last * self.dims);
            self.slots.insert(self.ids[slot].clone(), slot);
        } else {
            self.ids.pop();
            self.scopes.pop();
            self.statuses.pop();
            self.valid_untils.pop();
            self.scales.pop();
            self.values.truncate(last * self.dims);
        }
    }

    /// One record's vector, dequantized (`value × scale`).
    pub fn vector(&self, id: &str) -> Option<Vec<f32>> {
        let slot = *self.slots.get(id)?;
        let start = slot * self.dims;
        let scale = self.scales[slot];

        Some(
            self.values[start..start + self.dims]
                .iter()
                .map(|value| f32::from(*value) * scale)
                .collect(),
        )
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn apply(&mut self, changes: &[IndexChange]) {
        for change in changes {
            match change {
                IndexChange::Upsert {
                    id,
                    scope,
                    status,
                    valid_until,
                    embedding,
                } => self.upsert(id, scope, *status, *valid_until, embedding),
                IndexChange::Remove(id) => self.remove(id),
            }
        }
    }

    pub fn nearest(
        &self,
        query: &Embedding,
        k: usize,
        min_cosine: f32,
        accept: &dyn Fn(&str, Status, Option<Timestamp>) -> bool,
    ) -> Vec<(String, f32)> {
        if query.values.len() != self.dims {
            return Vec::new();
        }
        // A bounded heap keeps the `k` best, so only the winners' ids are cloned.
        let mut best: BinaryHeap<Ranked<'_>> =
            BinaryHeap::with_capacity(k.min(self.ids.len()).saturating_add(1));
        for slot in 0..self.ids.len() {
            if !accept(
                self.scope_name(self.scopes[slot]),
                self.statuses[slot],
                self.valid_untils[slot],
            ) {
                continue;
            }
            let start = slot * self.dims;
            let dot: i32 = query
                .values
                .iter()
                .zip(&self.values[start..start + self.dims])
                .map(|(left, right)| i32::from(*left) * i32::from(*right))
                .sum();
            let cosine = dot as f32 * query.scale * self.scales[slot];
            if cosine < min_cosine {
                continue;
            }
            let candidate = Ranked {
                cosine,
                id: &self.ids[slot],
            };
            if best.len() < k {
                best.push(candidate);
            } else if let Some(mut worst) = best.peek_mut()
                && candidate < *worst
            {
                *worst = candidate;
            }
        }

        best.into_sorted_vec()
            .into_iter()
            .map(|ranked| (ranked.id.to_string(), ranked.cosine))
            .collect()
    }

    fn intern(&mut self, scope: &str) -> u32 {
        if let Some(id) = self.scope_ids.get(scope) {
            return *id;
        }
        let id = self.scope_names.len() as u32;
        self.scope_names.push(scope.to_string());
        self.scope_ids.insert(scope.to_string(), id);

        id
    }

    fn scope_name(&self, id: u32) -> &str {
        &self.scope_names[id as usize]
    }
}

/// A candidate of `nearest`; the better one orders first: the higher cosine,
/// then the smaller id.
struct Ranked<'a> {
    cosine: f32,
    id: &'a str,
}

impl Ord for Ranked<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .cosine
            .partial_cmp(&self.cosine)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| self.id.cmp(other.id))
    }
}

impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Ranked<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Ranked<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn vector(values: &[f32]) -> Embedding {
        Embedding::from_f32(values).unwrap()
    }

    fn upsert(index: &mut VectorIndex, id: &str, values: &[f32]) {
        index.upsert(id, "global", Status::Unverified, None, &vector(values));
    }

    fn all(_scope: &str, _status: Status, _until: Option<Timestamp>) -> bool {
        true
    }

    #[test]
    fn vector_dequantizes_and_misses_unknown() {
        let mut index = VectorIndex::new(3);
        let original = [0.6_f32, -0.8, 0.0];
        upsert(&mut index, "a", &original);
        upsert(&mut index, "b", &[0.0, 0.0, 1.0]);

        let found = index.vector("a").unwrap();

        assert_eq!(found.len(), 3);
        for (found, expected) in found.iter().zip(original) {
            assert!(
                (found - expected).abs() <= 1.0 / 127.0,
                "{found} {expected}"
            );
        }
        assert!(index.vector("missing").is_none());
        index.remove("a");
        assert!(index.vector("a").is_none());
        assert!(index.vector("b").is_some());
    }

    #[test]
    fn nearest_orders_by_cosine_then_id() {
        let mut index = VectorIndex::new(2);
        upsert(&mut index, "b", &[1.0, 0.0]);
        upsert(&mut index, "a", &[1.0, 0.0]);
        upsert(&mut index, "c", &[0.0, 1.0]);

        let found = index.nearest(&vector(&[1.0, 0.0]), 5, 0.0, &all);

        assert_eq!(found[0].0, "a");
        assert_eq!(found[1].0, "b");
        assert_eq!(found[2].0, "c");
    }

    #[test]
    fn nearest_keeps_the_best_k_when_cosines_tie() {
        // Four directions over 200 records: most cosines tie exactly, so the
        // k-th place is decided by the id.
        let mut index = VectorIndex::new(4);
        let mut stored = Vec::new();
        let mut state = 7_u64;
        for slot in 0..200_u64 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let mut values = [0.1_f32; 4];
            values[(state >> 33) as usize % 4] = 1.0;
            let id = format!("r{:03}", (slot * 37) % 200);
            upsert(&mut index, &id, &values);
            stored.push((id, vector(&values)));
        }
        let query = vector(&[1.0, 0.1, 0.1, 0.1]);
        let mut expected: Vec<(String, f32)> = stored
            .iter()
            .map(|(id, embedding)| (id.clone(), query.cosine(embedding)))
            .collect();
        expected.sort_by(|left, right| {
            right
                .1
                .total_cmp(&left.1)
                .then_with(|| left.0.cmp(&right.0))
        });

        for k in [1, 5, 16, 63, 200, 500] {
            let found = index.nearest(&query, k, 0.0, &all);

            assert_eq!(found, expected[..k.min(expected.len())].to_vec(), "k = {k}");
        }
        assert!(index.nearest(&query, 0, 0.0, &all).is_empty());
    }

    #[test]
    fn nearest_applies_floor_and_filter() {
        let mut index = VectorIndex::new(2);
        upsert(&mut index, "right", &[1.0, 0.0]);
        index.upsert(
            "archived",
            "global",
            Status::Archived,
            None,
            &vector(&[1.0, 0.0]),
        );
        upsert(&mut index, "away", &[0.0, 1.0]);

        let found = index.nearest(&vector(&[1.0, 0.0]), 5, 0.5, &|_, status, _| {
            status != Status::Archived
        });

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "right");
    }

    #[test]
    fn upsert_replaces_in_place() {
        let mut index = VectorIndex::new(2);
        upsert(&mut index, "a", &[1.0, 0.0]);
        upsert(&mut index, "b", &[0.0, 1.0]);
        upsert(&mut index, "a", &[0.0, 1.0]);

        assert_eq!(index.len(), 2);
        let found = index.nearest(&vector(&[0.0, 1.0]), 2, 0.9, &all);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, "a");
    }

    #[test]
    fn remove_swaps_and_keeps_lookups_right() {
        let mut index = VectorIndex::new(2);
        upsert(&mut index, "a", &[1.0, 0.0]);
        upsert(&mut index, "b", &[0.0, 1.0]);
        upsert(&mut index, "c", &[1.0, 1.0]);
        index.remove("a");
        index.upsert("b", "global", Status::Confirmed, None, &vector(&[1.0, 1.0]));

        assert_eq!(index.len(), 2);
        assert!(
            index
                .nearest(&vector(&[1.0, 1.0]), 5, 0.9, &all)
                .iter()
                .any(|(id, _)| id == "b")
        );
        assert!(
            !index
                .nearest(&vector(&[1.0, 1.0]), 5, 0.0, &all)
                .iter()
                .any(|(id, _)| id == "a")
        );
    }

    #[test]
    fn scopes_are_interned() {
        let mut index = VectorIndex::new(2);
        for name in ["a", "b", "a", "a"] {
            index.upsert(
                name,
                "github.com/x/y",
                Status::Unverified,
                None,
                &vector(&[1.0, 0.0]),
            );
        }

        assert_eq!(index.scope_names.len(), 1);
        assert_eq!(index.scope_ids.len(), 1);
    }
}
