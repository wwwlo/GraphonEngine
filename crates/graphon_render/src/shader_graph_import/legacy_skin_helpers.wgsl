fn skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return skin_mats[base + joints.x] * weights.x
         + skin_mats[base + joints.y] * weights.y
         + skin_mats[base + joints.z] * weights.z
         + skin_mats[base + joints.w] * weights.w;
}

fn prev_skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return prev_skin_mats[base + joints.x] * weights.x
         + prev_skin_mats[base + joints.y] * weights.y
         + prev_skin_mats[base + joints.z] * weights.z
         + prev_skin_mats[base + joints.w] * weights.w;
}

