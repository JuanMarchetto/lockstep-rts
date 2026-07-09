pub type Fx = fixed::types::I16F16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Vec2Fx {
    pub x: Fx,
    pub y: Fx,
}

impl Vec2Fx {
    pub fn new(x: Fx, y: Fx) -> Self {
        Self { x, y }
    }

    // Raw bits carry 16 fractional bits, so the squared sum carries 32 and
    // its integer sqrt is back to 16. Exact within the map domain
    // (MAX_MAP_SIDE tiles); saturates at Fx::MAX beyond it instead of
    // wrapping negative.
    pub fn mag(self) -> Fx {
        let dx = i64::from(self.x.to_bits());
        let dy = i64::from(self.y.to_bits());
        let sq = (dx * dx) as u64 + (dy * dy) as u64;
        Fx::from_bits(sq.isqrt().min(i32::MAX as u64) as i32)
    }
}

impl Vec2Fx {
    pub const ZERO: Vec2Fx = Vec2Fx {
        x: Fx::from_bits(0),
        y: Fx::from_bits(0),
    };
}

impl core::ops::Add for Vec2Fx {
    type Output = Vec2Fx;

    fn add(self, rhs: Vec2Fx) -> Vec2Fx {
        Vec2Fx::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl core::ops::Sub for Vec2Fx {
    type Output = Vec2Fx;

    fn sub(self, rhs: Vec2Fx) -> Vec2Fx {
        Vec2Fx::new(self.x - rhs.x, self.y - rhs.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: i32, y: i32) -> Vec2Fx {
        Vec2Fx::new(Fx::from_num(x), Fx::from_num(y))
    }

    #[test]
    fn mag_pythagorean_triple() {
        assert_eq!(v(3, 4).mag(), Fx::from_num(5));
    }

    #[test]
    fn mag_zero() {
        assert_eq!(v(0, 0).mag(), Fx::ZERO);
    }

    #[test]
    fn mag_negative_components() {
        assert_eq!(v(-3, 4).mag(), Fx::from_num(5));
        assert_eq!(v(-3, -4).mag(), Fx::from_num(5));
    }

    #[test]
    fn mag_fractional() {
        let half = Fx::from_bits(1 << 15);
        assert_eq!(Vec2Fx::new(half, Fx::ZERO).mag(), half);
    }

    #[test]
    fn mag_one_ulp() {
        let ulp = Fx::from_bits(1);
        assert_eq!(Vec2Fx::new(ulp, Fx::ZERO).mag(), ulp);
    }

    #[test]
    fn mag_saturates_instead_of_wrapping_at_extreme_inputs() {
        let extreme = Vec2Fx::new(Fx::from_bits(i32::MIN), Fx::ZERO).mag();
        assert_eq!(extreme, Fx::from_bits(i32::MAX));
        let corner = Vec2Fx::new(Fx::from_bits(i32::MIN), Fx::from_bits(i32::MIN)).mag();
        assert_eq!(corner, Fx::from_bits(i32::MAX));
    }

    #[test]
    fn sub_componentwise() {
        assert_eq!(v(5, 7) - v(2, 3), v(3, 4));
    }

    #[test]
    fn add_componentwise_and_zero_identity() {
        assert_eq!(v(1, 2) + v(3, 4), v(4, 6));
        assert_eq!(v(5, -7) + Vec2Fx::ZERO, v(5, -7));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod prop_tests {
    use super::*;
    use proptest::prelude::*;

    const MAP_RAW: i32 = 128 << 16;

    proptest! {
        #[test]
        fn mag_is_exact_integer_sqrt_floor(xr in -MAP_RAW..MAP_RAW, yr in -MAP_RAW..MAP_RAW) {
            let m = Vec2Fx::new(Fx::from_bits(xr), Fx::from_bits(yr)).mag();
            let m = m.to_bits() as u64;
            let sq = (i64::from(xr) * i64::from(xr)) as u64
                + (i64::from(yr) * i64::from(yr)) as u64;
            prop_assert!(m * m <= sq);
            prop_assert!((m + 1) * (m + 1) > sq);
        }
    }
}
