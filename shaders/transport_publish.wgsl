#import "transport_hash.wgsl"
// Separate pass from traversal. One atomic winner per destination-cell address;
// ties/overflow cost reuse opportunities, never suppress an exact intersection.
@group(0) @binding(0) var<storage,read_write> words: array<atomic<u32>>;
@group(0) @binding(1) var<uniform> layout_info: vec4u; // W*H, sources/bank, buckets/bank, reserved

fn record4(row: u32) -> vec4f {
    let i = row * 4u;
    return bitcast<vec4f>(vec4u(atomicLoad(&words[i]), atomicLoad(&words[i+1u]),
        atomicLoad(&words[i+2u]), atomicLoad(&words[i+3u])));
}
@compute @workgroup_size(64)
fn publish(@builtin(global_invocation_id) gid: vec3u) {
    if gid.x >= layout_info.y { return; }
    let control = record4(layout_info.x);
    if control.z == 0.0 { return; }
    let stamp = u32(control.x);
    let bank = stamp & 1u;
    let rec = layout_info.x + 1u + (bank * layout_info.y + gid.x) * 7u;
    let origin = record4(rec);
    if origin.w != f32(stamp + 1u) { return; }
    let radiance = record4(rec + 3u);
    if !(radiance.w > 0.0) { return; }
    let endpoint = origin.xyz + record4(rec + 1u).xyz * 0.01 + record4(rec + 2u).xyz * radiance.w;
    if !all(abs(endpoint) < vec3f(1e8)) { return; }
    let id = vec3u(record4(rec+4u).xyz) | (vec3u(record4(rec+5u).xyz) << vec3u(16u));
    let bucket = transport_address(transport_cell(endpoint), id, layout_info.z);
    let start = (layout_info.x + 1u + 2u * layout_info.y * 7u) * 4u;
    // Store finite exact floats: consumers may read the arena through array<vec4f>.
    atomicMax(&words[start + bank * layout_info.z + bucket], bitcast<u32>(f32(gid.x+1u)));
}
