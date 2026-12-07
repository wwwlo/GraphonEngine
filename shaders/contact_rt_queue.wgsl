// Screen-miss classification and GPU-generated indirect arguments.
struct ContactParams {
    trace: vec4f,
    tuning: vec4f,
    source: vec4f,
}
@group(1) @binding(0) var queue_depth: texture_depth_2d;
@group(1) @binding(1) var queue_normal: texture_2d<f32>;
@group(1) @binding(2) var<uniform> contact_params: ContactParams;
@group(1) @binding(3) var queue_sun: texture_2d<u32>;
@group(1) @binding(4) var queue_local: texture_2d<u32>;
@group(1) @binding(5) var<storage, read_write> queue_rays: array<u32>;
// count, dispatch x/y/z (copied to a separate INDIRECT buffer).
@group(1) @binding(6) var<storage, read_write> queue_control: array<atomic<u32>>;
@group(1) @binding(7) var<uniform> queue_batch: vec4u; // first pixel, count, reserved, reserved
@group(1) @binding(8) var queue_visibility: texture_storage_2d_array<r32uint, write>;

var<workgroup> local_count: atomic<u32>;
var<workgroup> global_base: u32;

@compute @workgroup_size(64)
fn cs_contact_compact(@builtin(global_invocation_id) gid: vec3u,
                      @builtin(local_invocation_index) lane: u32) {
    if (lane == 0u) { atomicStore(&local_count, 0u); }
    workgroupBarrier();
    let index = queue_batch.x + gid.x;
    var mask = 0u;
    if (gid.x < queue_batch.y) {
        let raw = textureDimensions(queue_sun);
        let p = vec2i(vec2u(index % raw.x, index / raw.x));
        let sun = textureLoad(queue_sun, p, 0).r;
        if ((sun & 65535u) == 256u || (sun & 0x80000000u) != 0u) { mask |= 1u; }
        let lights = textureLoad(queue_local, p, 0);
        for (var slot = 0u; slot < 4u; slot += 1u) {
            if ((lights[slot] & 0x80008000u) != 0u) { mask |= 2u << slot; }
        }
    }
    let count = countOneBits(mask);
    let offset = atomicAdd(&local_count, count);
    workgroupBarrier();
    if (lane == 0u) {
        let total = atomicLoad(&local_count);
        global_base = 0u;
        if (total != 0u) { global_base = atomicAdd(&queue_control[0], total); }
    }
    workgroupBarrier();
    var dst = global_base + offset;
    for (var slot = 0u; slot < 5u; slot += 1u) {
        if ((mask & (1u << slot)) != 0u) {
            queue_rays[dst] = index * 5u + slot;
            dst += 1u;
        }
    }
}

@compute @workgroup_size(1)
fn cs_contact_args() {
    let count = atomicLoad(&queue_control[0]);
    atomicStore(&queue_control[1], (count + 63u) / 64u);
    atomicStore(&queue_control[2], 1u);
    atomicStore(&queue_control[3], 1u);
}
