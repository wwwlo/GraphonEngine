// Mesh JOINTS always use the source skeleton's indices. Dense LOD0 uses the
// historical base directly. Negative addresses point at a compact descriptor
// in the same mat4 array (see anim/skin_palette.rs); previous poses use the
// same physical slots after the history resolver has repacked/reset the actor.
const SKIN_INVALID_SLOT: u32 = 0xffffffffu;
const SKIN_IDENTITY: mat4x4f = mat4x4f(
    vec4f(1,0,0,0), vec4f(0,1,0,0), vec4f(0,0,1,0), vec4f(0,0,0,1));

fn skin_remap_word(base: u32, index: u32) -> f32 {
    let word = 2u + index;
    return skin_mats[base + word / 16u][(word / 4u) % 4u][word % 4u];
}

// Sparse exception map: removed logical ID -> retained ancestor's slot.
// For a retained ID, its compact index is its rank among all retained IDs.
fn skin_sparse_slot(base: u32, joint: u32, logical: u32, removed: u32) -> u32 {
    var lo = 0u;
    var hi = removed;
    while lo < hi {
        let mid = (lo + hi) / 2u;
        let key = skin_remap_word(base, 2u * mid);
        if !(key > 0.0 && key < f32(logical) && key == floor(key)) { return SKIN_INVALID_SLOT; }
        if u32(key) < joint { lo = mid + 1u; } else { hi = mid; }
    }
    if lo > joint { return SKIN_INVALID_SLOT; }
    let rank = joint - lo;
    if lo < removed && skin_remap_word(base, 2u * lo) == f32(joint) {
        let parent_slot = skin_remap_word(base, 2u * lo + 1u);
        if !(parent_slot >= 0.0 && parent_slot < f32(rank) && parent_slot == floor(parent_slot)) { return SKIN_INVALID_SLOT; }
        return u32(parent_slot);
    }
    return rank;
}

fn skin_joint_slots(encoded: f32, source_joints: vec4u, weights: vec4f) -> vec4u {
    // Importers may leave unused influences unspecified. They must never
    // cause an out-of-range fetch or reject the other, weighted influences.
    let joints = select(vec4u(0u), source_joints, weights != vec4f(0.0));
    let count = arrayLength(&skin_mats);
    let invalid = vec4u(SKIN_INVALID_SLOT);
    // f32::MAX is the host's unbound/overflow sentinel. Test before converting
    // to u32 (out-of-range float-to-integer conversions are not portable).
    if !(encoded >= -16777216.0 && encoded <= 16777215.0 && encoded == floor(encoded)) { return invalid; }
    if encoded >= 0.0 {
        let base = u32(encoded);
        if base >= count || any(joints >= vec4u(count - base)) { return invalid; }
        return vec4u(base) + joints;
    }
    let base = u32(-encoded - 1.0);
    if base >= count { return invalid; }
    let sizes = skin_mats[base][0].xy;
    let retained = abs(sizes.y);
    if !(sizes.x <= 256.0 && retained >= 1.0 && retained < sizes.x && all(sizes == floor(sizes))) {
        return invalid;
    }
    let logical = u32(sizes.x);
    let active_count = u32(retained);
    var header = (logical + 17u) / 16u;
    if any(joints >= vec4u(logical)) { return invalid; }
    if sizes.y < 0.0 {
        let removed = logical - active_count;
        if removed >= header { return invalid; } // At most 16 exceptions (256 joints).
        header = (2u * removed + 17u) / 16u;
        if header + active_count > count - base { return invalid; }
        let remap = vec4u(skin_sparse_slot(base,joints.x,logical,removed),
                          skin_sparse_slot(base,joints.y,logical,removed),
                          skin_sparse_slot(base,joints.z,logical,removed),
                          skin_sparse_slot(base,joints.w,logical,removed));
        if any(remap >= vec4u(active_count)) { return invalid; }
        return vec4u(base + header) + remap;
    }
    if header + active_count > count - base { return invalid; }
    let remap = vec4f(skin_remap_word(base,joints.x), skin_remap_word(base,joints.y),
                      skin_remap_word(base,joints.z), skin_remap_word(base,joints.w));
    if !(all(remap >= vec4f(0.0)) && all(remap < vec4f(sizes.y)) && all(remap == floor(remap))) {
        return invalid;
    }
    return vec4u(base + header) + vec4u(remap);
}

fn skin_matrix(slots: vec4u, weights: vec4f) -> mat4x4f {
    if slots.x == SKIN_INVALID_SLOT { return SKIN_IDENTITY; }
    return skin_mats[slots.x] * weights.x + skin_mats[slots.y] * weights.y
         + skin_mats[slots.z] * weights.z + skin_mats[slots.w] * weights.w;
}
