//! FNV-1a 64 — единая реализация хеша для ассет-uid, ключей вариантов
//! шейдер-графов и группировки uniform-страниц.
//!
//! FNV-1a выбран потому, что DefaultHasher не даёт гарантий между версиями
//! Rust, а хеши переживают перезапуски (uid в .meta, structure_key вариантов).

/// Хеш FNV-1a по байтам (offset basis/prime — стандартные 64-битные).
pub fn fnv1a(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in data {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::fnv1a;

    #[test]
    fn fnv1a_matches_known_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x85944171f73967e8);
    }
}
