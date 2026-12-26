// The history binding uses current slot addresses, even if another actor
// changed physical base. A changed local remap is reseeded with current pose.
fn prev_skin_matrix(slots: vec4u, weights: vec4f) -> mat4x4f {
    if any(slots >= vec4u(arrayLength(&prev_skin_mats))) { return SKIN_IDENTITY; }
    return prev_skin_mats[slots.x] * weights.x + prev_skin_mats[slots.y] * weights.y
         + prev_skin_mats[slots.z] * weights.z + prev_skin_mats[slots.w] * weights.w;
}
