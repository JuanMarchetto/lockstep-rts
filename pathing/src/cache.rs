use std::rc::Rc;

use crate::field::{FlowField, flow_from, integrate};
use crate::nav::NavGrid;

/// LRU cache of flow fields keyed by (goal tile, nav generation). Cached
/// fields are pure functions of their key, so the cache can never introduce
/// nondeterminism — it only saves recomputation.
pub struct FlowCache {
    capacity: usize,
    entries: Vec<Entry>,
    misses: u64,
}

struct Entry {
    goal: (u16, u16),
    generation: u32,
    flow: Rc<FlowField>,
}

impl FlowCache {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0);
        FlowCache {
            capacity,
            entries: Vec::new(),
            misses: 0,
        }
    }

    pub fn get(&mut self, nav: &NavGrid, goal: (u16, u16)) -> Rc<FlowField> {
        let generation = nav.generation();
        if let Some(i) = self
            .entries
            .iter()
            .position(|e| e.goal == goal && e.generation == generation)
        {
            let entry = self.entries.remove(i);
            let flow = entry.flow.clone();
            self.entries.push(entry);
            return flow;
        }
        self.misses += 1;
        let field = integrate(nav, goal);
        let flow = Rc::new(flow_from(&field, nav));
        if self.entries.len() == self.capacity {
            self.entries.remove(0);
        }
        self.entries.push(Entry {
            goal,
            generation,
            flow: flow.clone(),
        });
        flow
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_goal_hits_the_cache() {
        let nav = NavGrid::open(8, 8);
        let mut cache = FlowCache::new(4);
        let a = cache.get(&nav, (3, 3));
        let b = cache.get(&nav, (3, 3));
        assert_eq!(cache.misses(), 1);
        assert!(Rc::ptr_eq(&a, &b));
    }

    #[test]
    fn nav_change_invalidates() {
        let mut nav = NavGrid::open(8, 8);
        let mut cache = FlowCache::new(4);
        cache.get(&nav, (3, 3));
        nav.set_blocked(1, 1, true);
        cache.get(&nav, (3, 3));
        assert_eq!(cache.misses(), 2);
    }

    #[test]
    fn capacity_evicts_least_recently_used() {
        let nav = NavGrid::open(8, 8);
        let mut cache = FlowCache::new(2);
        cache.get(&nav, (0, 0));
        cache.get(&nav, (1, 1));
        cache.get(&nav, (0, 0));
        cache.get(&nav, (2, 2));
        assert_eq!(cache.len(), 2);
        cache.get(&nav, (0, 0));
        assert_eq!(cache.misses(), 3, "(0,0) must have survived as MRU");
        cache.get(&nav, (1, 1));
        assert_eq!(cache.misses(), 4, "(1,1) must have been evicted");
    }
}
