// Based on tinyNeDO engine.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified: extracted inline build_indirect kernel; overflow-safe ceil division.
struct IndParams { max_vt: u32, max_ee: u32, _p0: u32, _p1: u32 };
@group(0) @binding(0) var<uniform> ip: IndParams;
@group(0) @binding(1) var<storage, read_write> pair_counts: array<u32>;
@group(0) @binding(2) var<storage, read_write> indirect: array<u32>;
@compute @workgroup_size(1)
fn build_indirect() {
    let vt = min(pair_counts[0], ip.max_vt);
    let ee = min(pair_counts[1], ip.max_ee);
    pair_counts[0] = vt;
    pair_counts[1] = ee;
    indirect[0] = vt / 64u + select(0u, 1u, vt % 64u != 0u);
    indirect[1] = 1u; indirect[2] = 1u; indirect[3] = 0u;
    indirect[4] = ee / 64u + select(0u, 1u, ee % 64u != 0u);
    indirect[5] = 1u; indirect[6] = 1u; indirect[7] = 0u;
}
