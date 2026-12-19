// Non-unique integer addresses are only a shortlist. A match also verifies the
// complete cell and full primitive identity, never just this address.
fn transport_cell(position: vec3f) -> vec3i {
    return vec3i(floor(position * 8.0)); // 12.5 cm cells; reject outside range before converting
}
fn transport_address(cell: vec3i, surface: vec3u, count: u32) -> u32 {
    let v = bitcast<vec3u>(cell);
    var h = (v.x * 0x8da6b343u) ^ (v.y * 0xd8163841u) ^ (v.z * 0xcb1ab31fu);
    h ^= (surface.x * 0x9e3779b9u) ^ (surface.y * 0x85ebca6bu) ^ (surface.z * 0xc2b2ae35u);
    h ^= h >> 16u;
    h *= 0x7feb352du;
    return (h ^ (h >> 15u)) % count;
}
