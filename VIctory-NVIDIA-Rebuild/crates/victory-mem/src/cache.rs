//! Bounded LRU cache.
//!
//! A fixed-capacity cache with least-recently-used eviction. Used for shader,
//! pipeline, and texture caches so memory cannot grow without bound.
//!
//! Implementation: a `HashMap` for lookups plus a `VecDeque` of keys in
//! access order (most-recently-used at the back). On a hit the key is moved
//! to the back; on insert the new key goes to the back and the front is
//! evicted when over capacity.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// Bounded LRU cache mapping `K` to `V`.
pub struct LruCache<K, V> {
    capacity: usize,
    map: HashMap<K, V>,
    order: VecDeque<K>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl<K: Eq + Hash + Clone, V: Clone> LruCache<K, V> {
    /// Create a cache with the given capacity (max entries).
    pub fn with_capacity(capacity: usize) -> Self {
        assert!(capacity > 0);
        Self {
            capacity,
            map: HashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Look up a key, promoting it to most-recently-used.
    pub fn get(&mut self, key: &K) -> Option<V>
    where
        K: Eq + Hash,
    {
        if self.map.contains_key(key) {
            // Move to back of order.
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                let k = self.order.remove(pos).unwrap();
                self.order.push_back(k);
            }
            self.hits += 1;
            self.map.get(key).cloned()
        } else {
            self.misses += 1;
            None
        }
    }

    /// Insert a key-value pair, evicting the LRU entry if over capacity.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let evicted = if self.map.contains_key(&key) {
            // Update existing: move to back.
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                let k = self.order.remove(pos).unwrap();
                self.order.push_back(k);
            }
            self.map.insert(key, value.clone())
        } else {
            if self.map.len() >= self.capacity {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                    self.evictions += 1;
                    Some(old)
                } else {
                    None
                }
            } else {
                None
            };
            self.order.push_back(key.clone());
            self.map.insert(key, value.clone())
        };
        evicted
    }

    /// Remove a key.
    pub fn remove(&mut self, key: &K) -> Option<V>
    where
        K: Eq + Hash,
    {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.map.remove(key)
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            len: self.map.len(),
            capacity: self.capacity,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.map.iter()
    }
}

impl<K: Eq + Hash + Clone, V: Clone> Default for LruCache<K, V> {
    fn default() -> Self {
        Self::with_capacity(1024)
    }
}

#[derive(Debug, Clone, Default)]
pub struct CacheStats {
    pub len: usize,
    pub capacity: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_and_get() {
        let mut c: LruCache<&str, u32> = LruCache::with_capacity(2);
        c.insert("a", 1);
        c.insert("b", 2);
        assert_eq!(c.get(&"a"), Some(1));
        assert_eq!(c.get(&"b"), Some(2));
    }

    #[test]
    fn evicts_lru() {
        let mut c: LruCache<&str, u32> = LruCache::with_capacity(2);
        c.insert("a", 1);
        c.insert("b", 2);
        // get "a" to make it MRU, then insert "c" -> evicts "b".
        let _ = c.get(&"a");
        c.insert("c", 3);
        assert_eq!(c.get(&"b"), None);
        assert_eq!(c.get(&"a"), Some(1));
        assert_eq!(c.get(&"c"), Some(3));
        assert_eq!(c.stats().evictions, 1);
    }

    #[test]
    fn update_promotes() {
        let mut c: LruCache<&str, u32> = LruCache::with_capacity(2);
        c.insert("a", 1);
        c.insert("b", 2);
        c.get(&"a"); // a is MRU
        c.insert("c", 3); // evicts b
        assert_eq!(c.get(&"b"), None);
        assert_eq!(c.get(&"a"), Some(1));
    }
}
