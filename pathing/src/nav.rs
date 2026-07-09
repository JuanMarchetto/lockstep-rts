#[derive(Debug)]
pub struct NavGrid {
    w: u16,
    h: u16,
    blocked: Vec<bool>,
    generation: u32,
}

impl NavGrid {
    pub fn open(w: u16, h: u16) -> Self {
        Self::from_blocked_fn(w, h, |_, _| false)
    }

    pub fn from_blocked_fn(w: u16, h: u16, f: impl Fn(u16, u16) -> bool) -> Self {
        let mut blocked = Vec::with_capacity(usize::from(w) * usize::from(h));
        for y in 0..h {
            for x in 0..w {
                blocked.push(f(x, y));
            }
        }
        NavGrid {
            w,
            h,
            blocked,
            generation: 0,
        }
    }

    /// Out-of-bounds counts as blocked.
    pub fn is_blocked(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= i32::from(self.w) || y >= i32::from(self.h) {
            return true;
        }
        self.blocked[self.idx(x as u16, y as u16)]
    }

    pub fn set_blocked(&mut self, x: u16, y: u16, blocked: bool) {
        let i = self.idx(x, y);
        if self.blocked[i] != blocked {
            self.blocked[i] = blocked;
            self.generation += 1;
        }
    }

    pub fn width(&self) -> u16 {
        self.w
    }

    pub fn height(&self) -> u16 {
        self.h
    }

    /// Bumped on every effective passability change; flow-field cache keys
    /// include it so stale fields are never served.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub(crate) fn idx(&self, x: u16, y: u16) -> usize {
        usize::from(y) * usize::from(self.w) + usize::from(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_grid_is_all_passable_and_bounds_are_blocked() {
        let g = NavGrid::open(4, 3);
        assert!(!g.is_blocked(0, 0));
        assert!(!g.is_blocked(3, 2));
        assert!(g.is_blocked(-1, 0));
        assert!(g.is_blocked(4, 0));
        assert!(g.is_blocked(0, 3));
    }

    #[test]
    fn from_fn_and_set_blocked_roundtrip() {
        let mut g = NavGrid::from_blocked_fn(4, 4, |x, y| x == 1 && y == 2);
        assert!(g.is_blocked(1, 2));
        assert!(!g.is_blocked(2, 2));
        g.set_blocked(2, 2, true);
        assert!(g.is_blocked(2, 2));
        g.set_blocked(2, 2, false);
        assert!(!g.is_blocked(2, 2));
    }

    #[test]
    fn generation_bumps_only_on_effective_change() {
        let mut g = NavGrid::open(4, 4);
        let g0 = g.generation();
        g.set_blocked(1, 1, false);
        assert_eq!(g.generation(), g0, "no-op must not invalidate caches");
        g.set_blocked(1, 1, true);
        assert_eq!(g.generation(), g0 + 1);
        g.set_blocked(1, 1, true);
        assert_eq!(g.generation(), g0 + 1);
    }
}
