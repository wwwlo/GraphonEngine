// GPU-only producer for the SSR miss list and dispatch arguments. The consumer
// sees the list but never binds the argument buffer as storage.
struct DispatchArgs {
    x: atomic<u32>,
    y: atomic<u32>,
    z: u32,
}

@group(0) @binding(0) var ssr_mask: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> miss_list: array<atomic<u32>>;
@group(0) @binding(2) var<storage, read_write> args: DispatchArgs;

override DISPATCH_ROW_GROUPS: u32 = 256u;
override DISPATCH_MAX_ITEMS: u32 = 1073725440u;
const MISS_GROUP_SIZE: u32 = 64u;
const NO_SLOT: u32 = 0xffffffffu;

@compute @workgroup_size(1)
fn cs_zero_direct() {
    atomicStore(&miss_list[0], 0u);
}

@compute @workgroup_size(1)
fn cs_zero() {
    atomicStore(&miss_list[0], 0u);
    atomicStore(&args.x, 0u);
    atomicStore(&args.y, 1u);
    args.z = 1u;
}

fn compact_slot(pixel: vec2u, max_items: u32) -> u32 {
    // Flattening before checking x would alias the padded invocations with
    // the beginning of the next row at widths not divisible by eight.
    let dims = textureDimensions(ssr_mask);
    if (any(pixel >= dims) || textureLoad(ssr_mask, vec2i(pixel), 0).r <= 0.5) {
        return NO_SLOT;
    }
    let slot = atomicAdd(&miss_list[0], 1u);
    let capacity = min(arrayLength(&miss_list) - 1u, max_items);
    if (slot >= capacity) {
        return NO_SLOT;
    }
    atomicStore(&miss_list[1u + slot], pixel.x | (pixel.y << 16u));
    return slot;
}

@compute @workgroup_size(8, 8)
fn cs_compact_direct(@builtin(global_invocation_id) gid: vec3u) {
    _ = compact_slot(gid.xy, NO_SLOT);
}

@compute @workgroup_size(8, 8)
fn cs_compact(@builtin(global_invocation_id) gid: vec3u) {
    let slot = compact_slot(gid.xy, DISPATCH_MAX_ITEMS);
    if (slot == NO_SLOT) {
        return;
    }

    // Only the first item of a group can change its grid, not every miss.
    // Once x reaches the row width, only the first group in each following
    // row changes y. Both updates are monotonic, so workgroup ordering does
    // not matter. The compute pass boundary publishes the list and both axes.
    if (slot % MISS_GROUP_SIZE == 0u) {
        let group = slot / MISS_GROUP_SIZE;
        if (group < DISPATCH_ROW_GROUPS) {
            atomicMax(&args.x, group + 1u);
        } else if (group % DISPATCH_ROW_GROUPS == 0u) {
            atomicMax(&args.y, group / DISPATCH_ROW_GROUPS + 1u);
        }
    }
}