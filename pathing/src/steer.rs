use fxmath::{Fx, Vec2Fx};

use crate::field::DIRS;

/// Per-tile unit index buckets, rebuilt every tick in unit-index order.
/// Plain vectors indexed by tile — no hashing anywhere near sim state.
pub struct TileBuckets {
    w: u16,
    h: u16,
    buckets: Vec<Vec<u32>>,
}

impl TileBuckets {
    pub fn new(w: u16, h: u16) -> Self {
        TileBuckets {
            w,
            h,
            buckets: vec![Vec::new(); usize::from(w) * usize::from(h)],
        }
    }

    pub fn rebuild(&mut self, units: impl Iterator<Item = (u32, Vec2Fx)>) {
        for b in &mut self.buckets {
            b.clear();
        }
        for (id, pos) in units {
            let (tx, ty) = self.tile_of(pos);
            self.buckets[usize::from(ty) * usize::from(self.w) + usize::from(tx)].push(id);
        }
    }

    /// Visits every unit whose tile intersects the square of `radius` around
    /// `pos`, in tile-scan then insertion order.
    pub fn for_each_near(&self, pos: Vec2Fx, radius: Fx, mut f: impl FnMut(u32)) {
        let x0 = ((pos.x - radius).to_bits() >> 16).max(0) as u16;
        let y0 = ((pos.y - radius).to_bits() >> 16).max(0) as u16;
        let x1 = (((pos.x + radius).to_bits() >> 16).max(0) as u16).min(self.w - 1);
        let y1 = (((pos.y + radius).to_bits() >> 16).max(0) as u16).min(self.h - 1);
        for ty in y0..=y1 {
            for tx in x0..=x1 {
                for &id in &self.buckets[usize::from(ty) * usize::from(self.w) + usize::from(tx)] {
                    f(id);
                }
            }
        }
    }

    fn tile_of(&self, pos: Vec2Fx) -> (u16, u16) {
        let tx = (pos.x.to_bits() >> 16).clamp(0, i32::from(self.w) - 1) as u16;
        let ty = (pos.y.to_bits() >> 16).clamp(0, i32::from(self.h) - 1) as u16;
        (tx, ty)
    }
}

/// Separation push away from neighbors closer than `radius`. Exact overlaps
/// resolve via an index-derived direction so two stacked units always split
/// deterministically.
pub fn separation(
    self_id: u32,
    pos: Vec2Fx,
    radius: Fx,
    buckets: &TileBuckets,
    positions: &[Vec2Fx],
) -> Vec2Fx {
    let mut px: i64 = 0;
    let mut py: i64 = 0;
    buckets.for_each_near(pos, radius, |id| {
        if id == self_id {
            return;
        }
        let d = pos - positions[id as usize];
        let dist = d.mag();
        if dist >= radius {
            return;
        }
        let weight = i64::from((radius - dist).to_bits());
        if dist == Fx::ZERO {
            let dir = DIRS[usize::from(((self_id ^ id) & 7) as u8)];
            let sign = if self_id < id { -1 } else { 1 };
            px += sign * ((i64::from(dir.x.to_bits()) * weight) >> 16);
            py += sign * ((i64::from(dir.y.to_bits()) * weight) >> 16);
        } else {
            px += i64::from(d.x.to_bits()) * weight / i64::from(dist.to_bits());
            py += i64::from(d.y.to_bits()) * weight / i64::from(dist.to_bits());
        }
    });
    let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    Vec2Fx::new(Fx::from_bits(clamp(px)), Fx::from_bits(clamp(py)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fx(v: i32) -> Fx {
        Fx::from_num(v)
    }

    fn half() -> Fx {
        Fx::from_bits(1 << 15)
    }

    fn buckets_for(positions: &[Vec2Fx]) -> TileBuckets {
        let mut b = TileBuckets::new(16, 16);
        b.rebuild(
            positions
                .iter()
                .copied()
                .enumerate()
                .map(|(i, p)| (i as u32, p)),
        );
        b
    }

    #[test]
    fn for_each_near_finds_same_and_adjacent_tile_units() {
        let positions = vec![
            Vec2Fx::new(fx(5), fx(5)),
            Vec2Fx::new(fx(5) + half(), fx(5)),
            Vec2Fx::new(fx(12), fx(12)),
        ];
        let b = buckets_for(&positions);
        let mut seen = Vec::new();
        b.for_each_near(positions[0], Fx::ONE, |i| seen.push(i));
        assert!(seen.contains(&0));
        assert!(seen.contains(&1));
        assert!(!seen.contains(&2));
    }

    #[test]
    fn overlapping_units_push_apart_in_opposite_directions() {
        let positions = vec![
            Vec2Fx::new(fx(5), fx(5)),
            Vec2Fx::new(fx(5) + half(), fx(5)),
        ];
        let b = buckets_for(&positions);
        let p0 = separation(0, positions[0], Fx::ONE, &b, &positions);
        let p1 = separation(1, positions[1], Fx::ONE, &b, &positions);
        assert!(p0.x < Fx::ZERO, "unit 0 pushed away from unit 1: {p0:?}");
        assert!(p1.x > Fx::ZERO, "unit 1 pushed away from unit 0: {p1:?}");
        assert_eq!(p0.y, Fx::ZERO);
        assert_eq!(p1.y, Fx::ZERO);
    }

    #[test]
    fn isolated_unit_gets_zero_push() {
        let positions = vec![Vec2Fx::new(fx(5), fx(5)), Vec2Fx::new(fx(9), fx(9))];
        let b = buckets_for(&positions);
        assert_eq!(
            separation(0, positions[0], Fx::ONE, &b, &positions),
            Vec2Fx::ZERO
        );
    }

    #[test]
    fn exact_overlap_still_separates_deterministically() {
        let p = Vec2Fx::new(fx(5), fx(5));
        let positions = vec![p, p];
        let b = buckets_for(&positions);
        let p0 = separation(0, p, Fx::ONE, &b, &positions);
        let p1 = separation(1, p, Fx::ONE, &b, &positions);
        assert_ne!(p0, Vec2Fx::ZERO);
        assert_ne!(p1, Vec2Fx::ZERO);
        let again = separation(0, p, Fx::ONE, &b, &positions);
        assert_eq!(p0, again);
    }
}
