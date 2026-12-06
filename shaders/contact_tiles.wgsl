// Compact tiles containing at least one valid opaque receiver.
@group(0) @binding(0) var depth_tex: texture_depth_2d;
@group(0) @binding(1) var<storage, read_write> tile_coords: array<vec2u>;
@group(0) @binding(2) var<storage, read_write> indirect_args: array<atomic<u32>>;
var<workgroup> occupied: atomic<u32>;

@compute @workgroup_size(8, 8, 1)
fn cs_contact_tiles(@builtin(workgroup_id) tile: vec3u,
                    @builtin(local_invocation_id) lid: vec3u,
                    @builtin(local_invocation_index) lane: u32) {
    if (lane == 0u) { atomicStore(&occupied, 0u); }
    workgroupBarrier();
    let raw = tile_coords[0];
    let p = tile.xy * 8u + lid.xy;
    if (all(p < raw)) {
        let dims = textureDimensions(depth_tex);
        let uv = (vec2f(p) + 0.5) / vec2f(raw);
        let receiver = min(vec2u(uv * vec2f(dims)), dims - vec2u(1u));
        if (textureLoad(depth_tex, vec2i(receiver), 0) < 1.0) {
            atomicOr(&occupied, 1u);
        }
    }
    workgroupBarrier();
    if (lane == 0u && atomicLoad(&occupied) != 0u) {
        let index = atomicAdd(&indirect_args[1], 1u);
        tile_coords[index + 1u] = tile.xy;
    }
}
