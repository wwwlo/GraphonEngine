// Boundaries are quadratic in normalized slice index. This spends half the
// grid on the nearest quarter of the range, without pow/log in the pixel march.
// A cell stores an average per metre: centers, jitter and clipping are linear
// in metric view depth *inside* the cell, not in squared texture coordinates.
fn fog_slice_bounds(index: f32, count: f32, near: f32, far: f32) -> vec2f {
    let u = vec2f(index, index + 1.) / count;
    return vec2f(near) + (far - near) * u * u;
}

fn fog_slice_index(z: f32, count: f32, near: f32, far: f32) -> f32 {
    return min(floor(count * sqrt(max(0., (z-near)/(far-near)))), count-1.);
}

// Only called with near <= z < far. Linear interpolation within the actual
// interval maps its geometric midpoint to the texel center.
fn fog_slice_texcoord(z: f32, count: f32, near: f32, far: f32) -> f32 {
    let cell = fog_slice_index(z, count, near, far);
    let bounds = fog_slice_bounds(cell, count, near, far);
    return (cell + (z-bounds.x) / max(bounds.y-bounds.x, 1e-12)) / count;
}

// Intersection in view-space metres. Invert/empty spans are rejected by caller.
fn fog_slice_overlap(cell: vec2f, segment: vec2f) -> vec2f {
    return vec2f(max(cell.x, segment.x), min(cell.y, segment.y));
}

// Keep at least the previous eight samples per *linear* cell length. A
// quadratic cell is less than two linear cells wide, so the bound is 16.
fn fog_baked_taps(slice_width_ratio: f32, coverage: f32) -> u32 {
    return u32(clamp(ceil(8. * slice_width_ratio * coverage), 8., 16.));
}
