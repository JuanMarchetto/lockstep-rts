#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SlotId {
    pub index: u32,
    pub generation: u32,
}

/// Generational slot allocator shared by every archetype store. Freed slots
/// are reused LIFO; generations invalidate stale ids. Iteration is always
/// ascending index order — the determinism contract for every system loop.
#[derive(Clone, Debug, Default)]
pub struct Slots {
    generations: Vec<u32>,
    alive: Vec<bool>,
    free: Vec<u32>,
    live: u32,
}

impl Slots {
    pub fn new() -> Self {
        Slots::default()
    }

    /// Returns the id and whether an existing row was reused (caller
    /// overwrites SoA rows) or a fresh row must be pushed.
    pub fn spawn(&mut self) -> (SlotId, bool) {
        self.live += 1;
        if let Some(index) = self.free.pop() {
            let i = index as usize;
            self.generations[i] += 1;
            self.alive[i] = true;
            (
                SlotId {
                    index,
                    generation: self.generations[i],
                },
                true,
            )
        } else {
            let index = self.generations.len() as u32;
            self.generations.push(0);
            self.alive.push(true);
            (
                SlotId {
                    index,
                    generation: 0,
                },
                false,
            )
        }
    }

    /// Returns false (and does nothing) if the id is stale or already dead.
    pub fn kill(&mut self, id: SlotId) -> bool {
        if !self.is_live(id) {
            return false;
        }
        self.alive[id.index as usize] = false;
        self.free.push(id.index);
        self.live -= 1;
        true
    }

    pub fn is_live(&self, id: SlotId) -> bool {
        let i = id.index as usize;
        i < self.generations.len() && self.alive[i] && self.generations[i] == id.generation
    }

    pub fn rows(&self) -> usize {
        self.generations.len()
    }

    pub fn live_count(&self) -> u32 {
        self.live
    }

    pub fn gen_of_row(&self, index: u32) -> u32 {
        self.generations[index as usize]
    }

    pub fn iter_live(&self) -> impl Iterator<Item = SlotId> + '_ {
        self.alive
            .iter()
            .enumerate()
            .filter(|(_, a)| **a)
            .map(|(i, _)| SlotId {
                index: i as u32,
                generation: self.generations[i],
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_appends_fresh_rows_in_order() {
        let mut s = Slots::new();
        let (a, ra) = s.spawn();
        let (b, rb) = s.spawn();
        assert_eq!((a.index, a.generation, ra), (0, 0, false));
        assert_eq!((b.index, b.generation, rb), (1, 0, false));
        assert_eq!(s.rows(), 2);
        assert_eq!(s.live_count(), 2);
    }

    #[test]
    fn kill_then_spawn_reuses_lifo_with_bumped_gen() {
        let mut s = Slots::new();
        let (a, _) = s.spawn();
        let (b, _) = s.spawn();
        assert!(s.kill(a));
        assert!(s.kill(b));
        let (c, reused) = s.spawn();
        assert!(reused);
        assert_eq!(c.index, b.index, "LIFO reuse");
        assert_eq!(c.generation, b.generation + 1);
        assert_eq!(s.live_count(), 1);
    }

    #[test]
    fn stale_ids_are_dead_forever() {
        let mut s = Slots::new();
        let (a, _) = s.spawn();
        s.kill(a);
        let (b, _) = s.spawn();
        assert_eq!(a.index, b.index);
        assert!(!s.is_live(a), "stale gen must not resurrect");
        assert!(s.is_live(b));
        assert!(!s.kill(a), "stale kill is a no-op");
        assert!(s.is_live(b), "stale kill must not touch the new occupant");
    }

    #[test]
    fn double_kill_is_a_noop() {
        let mut s = Slots::new();
        let (a, _) = s.spawn();
        assert!(s.kill(a));
        assert!(!s.kill(a));
        assert_eq!(s.live_count(), 0);
    }

    #[test]
    fn iter_live_skips_dead_and_keeps_index_order() {
        let mut s = Slots::new();
        let ids: Vec<_> = (0..5).map(|_| s.spawn().0).collect();
        s.kill(ids[1]);
        s.kill(ids[3]);
        let live: Vec<u32> = s.iter_live().map(|id| id.index).collect();
        assert_eq!(live, vec![0, 2, 4]);
    }
}
