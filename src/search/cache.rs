//! Provider answers kept by key, so a repeated search does not call the provider again.

use std::collections::{HashMap, VecDeque};

/// At most `capacity` entries; the oldest goes first.
pub struct FifoCache<V> {
    entries: HashMap<String, V>,
    /// Keys of `entries` in insertion order.
    order: VecDeque<String>,
    capacity: usize,
}

impl<V: Clone> FifoCache<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    pub fn get(&self, key: &str) -> Option<V> {
        self.entries.get(key).cloned()
    }

    /// Stores `value` under `key`, dropping the oldest entry beyond the capacity.
    pub fn put(&mut self, key: String, value: V) {
        if let Some(slot) = self.entries.get_mut(&key) {
            *slot = value;
            return;
        }
        if self.order.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}
