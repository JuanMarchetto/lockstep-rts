use core::hash::Hasher;

/// Every write goes through explicit little-endian bytes: the hash must never
/// depend on struct layout, padding or host endianness.
pub struct StateHasher(twox_hash::XxHash64);

impl StateHasher {
    pub fn new() -> Self {
        Self(twox_hash::XxHash64::with_seed(0))
    }

    pub fn write_u8(&mut self, v: u8) {
        self.0.write(&[v]);
    }

    pub fn write_u16(&mut self, v: u16) {
        self.0.write(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.0.write(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.0.write(&v.to_le_bytes());
    }

    pub fn write_i32(&mut self, v: i32) {
        self.0.write(&v.to_le_bytes());
    }

    pub fn finish(self) -> u64 {
        self.0.finish()
    }
}

impl Default for StateHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_streams_hash_equal() {
        let mut a = StateHasher::new();
        let mut b = StateHasher::new();
        for h in [&mut a, &mut b] {
            h.write_u32(7);
            h.write_i32(-1);
            h.write_u64(u64::MAX);
        }
        assert_eq!(a.finish(), b.finish());
    }

    #[test]
    fn order_matters() {
        let mut a = StateHasher::new();
        a.write_u32(1);
        a.write_u32(2);
        let mut b = StateHasher::new();
        b.write_u32(2);
        b.write_u32(1);
        assert_ne!(a.finish(), b.finish());
    }

    #[test]
    fn width_matters() {
        let mut a = StateHasher::new();
        a.write_u32(0);
        let mut b = StateHasher::new();
        b.write_u64(0);
        assert_ne!(a.finish(), b.finish());
    }

    // Regression anchor: xxHash64(seed 0) of the empty stream. If this ever
    // changes, every golden file in the repo is invalid.
    #[test]
    fn empty_stream_constant() {
        assert_eq!(StateHasher::new().finish(), 0xef46_db37_51d8_e999);
    }
}
