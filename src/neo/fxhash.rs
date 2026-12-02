// 木づくり（何百万の「親 + 名前 → 番号」）向けの、軽いハッシュ（rustc の FxHash と同じ式）。
// 標準の SipHash は攻撃に強い代わりに遅い。ここで扱うのは手元のファイル名なので、速さを取る。依存は増やさない。
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default, Clone, Copy)]
pub struct FxHasher {
    hash: u64,
}

const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl FxHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.hash = (self.hash.rotate_left(5) ^ w).wrapping_mul(SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut b = bytes;
        while b.len() >= 8 {
            self.add(u64::from_le_bytes(b[..8].try_into().unwrap()));
            b = &b[8..];
        }
        if b.len() >= 4 {
            self.add(u32::from_le_bytes(b[..4].try_into().unwrap()) as u64);
            b = &b[4..];
        }
        for &x in b {
            self.add(x as u64);
        }
    }
    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
}

pub type FxMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<FxHasher>>;

/// 大きさを見込んだ空の表。
#[cfg(test)]
pub fn map_with_capacity<K, V>(n: usize) -> FxMap<K, V> {
    FxMap::with_capacity_and_hasher(n, Default::default())
}

#[cfg(test)]
mod tests {
    #[test]
    fn map_works_with_str_keys() {
        let mut m = super::map_with_capacity::<(usize, &str), usize>(4);
        m.insert((0, "a"), 1);
        m.insert((0, "b"), 2);
        m.insert((1, "a"), 3);
        assert_eq!(m.get(&(0, "a")), Some(&1));
        assert_eq!(m.get(&(1, "a")), Some(&3));
        assert_eq!(m.get(&(1, "b")), None);
    }
}
