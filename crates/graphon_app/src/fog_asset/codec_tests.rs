use super::*;
use std::io::Cursor;
fn roundtrip(format: FogFieldFormat, samples: &[f32]) -> (Vec<u8>, FogFieldSnapshot) {
    let source = encode(91, 47, [2, 2, 2], format, samples).unwrap();
    let mut bytes = Vec::new();
    write_field(&mut bytes, &source).unwrap();
    let disk = read_field(&mut Cursor::new(&bytes), bytes.len() as u64, 91, 47).unwrap();
    (bytes, disk)
}
#[test]
fn r8_scale_and_half_float_roundtrip() {
    let vals = [0., 0.125, 0.25, 1., 2., 4., 8., 16.];
    let (_, a) = roundtrip(FogFieldFormat::R8Unorm, &vals);
    assert_eq!(a.scale, 16.);
    assert_eq!(a.data[7], 255);
    let (_, b) = roundtrip(FogFieldFormat::R16Float, &vals);
    for (i, p) in b.data.chunks_exact(2).enumerate() {
        assert_eq!(
            half::f16::from_le_bytes([p[0], p[1]]).to_f32() * b.scale,
            vals[i]
        );
    }
    let (_, zero) = roundtrip(FogFieldFormat::R8Unorm, &[0.; 8]);
    assert!(zero.data.iter().all(|x| *x == 0));
}
#[test]
fn malformed_header_truncation_trailer_hash_and_wrong_generation_fail_closed() {
    let (b, _) = roundtrip(FogFieldFormat::R8Unorm, &[1.; 8]);
    for index in [0, 4, 6, 8, 12, 16, 20, 24, 28, 36, 44, 52, HEADER] {
        let mut bad = b.clone();
        bad[index] ^= 0xff;
        assert!(
            read_field(&mut Cursor::new(&bad), bad.len() as u64, 91, 47).is_err(),
            "byte {index}"
        );
    }
    for n in [0, 23, HEADER, HEADER + 7, HEADER + 9] {
        assert!(read_field(&mut Cursor::new(&b), n as u64, 91, 47).is_err());
    }
    assert!(read_field(&mut Cursor::new(&b), b.len() as u64, 91, 48).is_err());
    assert!(encode(91, 47, [2, 2, 2], FogFieldFormat::R16Float, &[f32::NAN; 8]).is_err());
}
