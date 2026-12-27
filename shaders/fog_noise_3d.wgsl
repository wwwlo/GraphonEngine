// World-space density noise. Each corner has independent XYZ coordinates;
// this is not a projection or a combination of planar noise slices.
fn fog_lattice_random(cell: vec3u) -> f32 {
    let c = cell & vec3u(4095u);
    var h = c.x * 1597334677u ^ c.y * 3812015801u ^ c.z * 2798796415u;
    h ^= h >> 16u;
    h *= 2246822519u;
    h ^= h >> 13u;
    return f32(h >> 8u) * (1.0 / 16777216.0);
}

fn fog_filtered_octave(p: vec3f, footprint: f32) -> f32 {
    // At two lattice cells per sample, use the expected value rather than
    // aliasing unresolved fluctuations into the temporal accumulation.
    if footprint >= 2.0 { return 0.5; }
    let lattice = floor(p);
    let cell = vec3u(lattice - floor(lattice * (1.0 / 4096.0)) * 4096.0);
    let u = smoothstep(vec3f(0.), vec3f(1.), fract(p));
    let a = mix(fog_lattice_random(cell), fog_lattice_random(cell + vec3u(1,0,0)), u.x);
    let b = mix(fog_lattice_random(cell + vec3u(0,1,0)), fog_lattice_random(cell + vec3u(1,1,0)), u.x);
    let c = mix(fog_lattice_random(cell + vec3u(0,0,1)), fog_lattice_random(cell + vec3u(1,0,1)), u.x);
    let d = mix(fog_lattice_random(cell + vec3u(0,1,1)), fog_lattice_random(cell + vec3u(1,1,1)), u.x);
    let value = mix(mix(a, b, u.y), mix(c, d, u.y), u.z);
    return mix(value, 0.5, smoothstep(0.5, 2.0, footprint));
}

fn fog_volume_noise(world: vec3f, wind_xz: vec2f, time: f32, scale: f32, footprint_m: f32) -> f32 {
    // Evaluate the material point before advection. Wind is in metres/sec;
    // editing the spatial frequency must not change its physical speed.
    let p = (world - vec3f(wind_xz.x, 0., wind_xz.y) * time) * scale;
    let width = max(footprint_m, 0.) * scale;
    let base = fog_filtered_octave(p, width);
    let detail = fog_filtered_octave(p.zxy * 2.0 + vec3f(91., 53., 17.), width * 2.0);
    return mix(base, detail, 1.0 / 3.0);
}

// World-space reprojection follows stationary lighting and boundaries, not the
// advected density field. Limit the EMA's lag to roughly half a lattice cell.
fn fog_noise_history_weight(history: f32, travel_cells: f32, strength: f32,
                            masked: bool, current_density: f32, previous_density: f32) -> f32 {
    if strength <= 0.0 || travel_cells <= 0.0 { return history; }
    var rejection = min(2.0 * travel_cells, 1.0);
    if masked {
        // A PNG may have sub-cell features. Reject mismatched density instead
        // of assuming that the procedural lattice sets its bandwidth as well.
        let relative = abs(previous_density-current_density) / max(max(current_density,previous_density),1e-5);
        rejection = max(rejection, smoothstep(0.05,0.25,relative));
    }
    return min(history, 1.0 - strength * rejection);
}
