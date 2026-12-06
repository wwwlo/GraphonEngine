from pathlib import Path
p=Path("crates/graphon_app/src/bin/decal_smoke.rs")
s=p.read_text(encoding="utf-8")
a=s.index("    assert_eq!(\n        &settled[3 * stride..]")
b=s.index('    println!("decal_motion:',a)
s=s[:a]+'''    // IEEE half-float +0 and -0 have identical motion semantics. A
    // different decal footprint can change the sign of a written zero.
    let mismatches = settled[3 * stride..].chunks_exact(2)
        .zip(stationary[3 * stride..].chunks_exact(2))
        .filter(|(a, b)| {
            let a = u16::from_le_bytes([a[0], a[1]]);
            let b = u16::from_le_bytes([b[0], b[1]]);
            a != b && (a & 0x7fff != 0 || b & 0x7fff != 0)
        }).count();
    assert_eq!(mismatches, 0, "static geometry velocity not restored");
'''+s[b:]
p.write_text(s,encoding="utf-8")
