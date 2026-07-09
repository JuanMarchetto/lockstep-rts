pub struct Pcg32 {
    state: u64,
    inc: u64,
}

const MUL: u64 = 6_364_136_223_846_793_005;

impl Pcg32 {
    pub fn new(seed: u64, seq: u64) -> Self {
        let mut rng = Pcg32 {
            state: 0,
            inc: (seq << 1) | 1,
        };
        rng.next_u32();
        rng.state = rng.state.wrapping_add(seed);
        rng.next_u32();
        rng
    }

    pub fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old.wrapping_mul(MUL).wrapping_add(self.inc);
        let xorshifted = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    /// Modulo bias accepted for E0: affects distribution, never determinism.
    /// Panics on `bound == 0` (deterministically, in every build profile).
    pub fn next_bounded(&mut self, bound: u32) -> u32 {
        self.next_u32() % bound
    }

    pub fn state_for_hash(&self) -> (u64, u64) {
        (self.state, self.inc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_official_pcg32_round_1_vectors() {
        let mut rng = Pcg32::new(42, 54);
        let expected: [u32; 6] = [
            0xa15c_02b7,
            0x7b47_f409,
            0xba1d_3330,
            0x83d2_f293,
            0xbfa4_784b,
            0xcbed_606e,
        ];
        for e in expected {
            assert_eq!(rng.next_u32(), e);
        }
    }

    #[test]
    fn same_seed_same_stream() {
        let mut a = Pcg32::new(7, 1);
        let mut b = Pcg32::new(7, 1);
        for _ in 0..100 {
            assert_eq!(a.next_u32(), b.next_u32());
        }
    }

    #[test]
    fn bounded_stays_in_range() {
        let mut rng = Pcg32::new(1, 1);
        for _ in 0..1000 {
            assert!(rng.next_bounded(37) < 37);
        }
    }

    #[test]
    #[should_panic]
    fn next_bounded_zero_bound_panics() {
        Pcg32::new(1, 1).next_bounded(0);
    }

    #[test]
    fn state_for_hash_changes_after_draw() {
        let mut rng = Pcg32::new(9, 2);
        let before = rng.state_for_hash();
        rng.next_u32();
        assert_ne!(before, rng.state_for_hash());
    }
}
