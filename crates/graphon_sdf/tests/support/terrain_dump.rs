//! Acceptance input exported from the engine's resolved mesh registry (LE).
use std::io::{Cursor, Read};
pub type Part = (u32, String, Vec<[f32; 3]>, Vec<u32>);
pub fn load() -> Vec<Part> {
    let raw = std::fs::read(std::env::var("GRAPHON_TERRAIN_ORACLE_DUMP").unwrap()).unwrap();
    let mut r = Cursor::new(raw);
    fn u(r: &mut impl Read) -> u32 {
        let mut b = [0; 4];
        r.read_exact(&mut b).unwrap();
        u32::from_le_bytes(b)
    }
    let count = u(&mut r);
    let mut parts = Vec::new();
    for _ in 0..count {
        let owner = u(&mut r);
        let mut name = vec![0; u(&mut r) as usize];
        r.read_exact(&mut name).unwrap();
        let nv = u(&mut r);
        let ni = u(&mut r);
        let positions: Vec<[f32; 3]> = (0..nv)
            .map(|_| std::array::from_fn(|_| f32::from_bits(u(&mut r))))
            .collect();
        let indices: Vec<_> = (0..ni).map(|_| u(&mut r)).collect();
        parts.push((owner, String::from_utf8(name).unwrap(), positions, indices));
    }
    assert_eq!(r.position(), r.get_ref().len() as u64);
    parts
}
