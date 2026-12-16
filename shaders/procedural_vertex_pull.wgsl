// Deterministic analytical plant geometry. No per-plant vertex array,
// index array or host-side mesh baking. Shared by portable Vertex Pulling
// and optional Compute materialization (same topology and deformation math).
//
// Each draw uses 9 vertices per grass blade, 45 per five-blade clump,
// or 6 for a simple leaf/billboard. The MeshVariant kind stays on the
// existing mesh pipeline. Pass CURRENT and PREVIOUS time independently to
// this pure function to preserve motion vectors and TAA history.

struct ProceduralPlant {
    root_height: vec4f,
    rotation: vec4f,
    shape: vec4f,
    wind: vec4f,
    identity: vec4u,
};

struct ProceduralVertex {
    position: vec3f,
    normal: vec3f,
    uv: vec2f,
    tangent: vec4f,
};

fn plant_hash32(value: u32) -> u32 {
    var x = value ^ (value >> 16u);
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}
fn plant_random01(x: u32) -> f32 {
    return f32(plant_hash32(x) >> 8u) * (1.0 / 16777216.0);
}
fn plant_quaternion_rotate(q: vec4f, p: vec3f) -> vec3f {
    let v = cross(q.xyz, p);
    return p + 2.0 * (q.w * v + cross(q.xyz, v));
}
fn plant_corner9(local_index: u32) -> u32 {
    // Triangle list: (0,1,2), (1,3,2), (2,3,4).
    switch(local_index % 9u) {
        case 0u: { return 0u; }
        case 1u, 3u: { return 1u; }
        case 2u, 5u, 6u: { return 2u; }
        case 4u, 7u: { return 3u; }
        default: { return 4u; }
    }
}
fn plant_corner6(local_index: u32) -> u32 {
    switch(local_index % 6u) {
        case 0u, 3u: { return 0u; }
        case 1u: { return 1u; }
        case 2u, 4u: { return 2u; }
        default: { return 3u; }
    }
}

/// Pure vertex reconstruction; identical arguments yield identical geometry.
/// A previous-frame evaluation differs only in time; root and identity stay
/// stable across GPU scatter dirty-tile updates (or history must reset).
fn plant_pull_vertex(
    plant: ProceduralPlant,
    vertex_index: u32,
    time_seconds: f32,
    wind_direction: vec3f,
    camera_world_position: vec3f,
) -> ProceduralVertex {
    let kind = plant.identity.x;
    let clump = kind == 1u;
    let leaf = kind == 2u;
    let billboard = kind == 3u;
    let blade_id = select(0u, vertex_index / 9u, clump);
    let corner = select(
        plant_corner9(vertex_index),
        plant_corner6(vertex_index),
        leaf || billboard,
    );

    let seed = plant_hash32(plant.identity.z ^ (blade_id * 0x9e3779b9u));
    let variation = plant_random01(seed);
    let angle = variation * 6.28318530718
        + f32(blade_id) * 2.39996323;
    let dx = vec3f(cos(angle), 0.0, sin(angle));
    let dz = vec3f(-dx.z, 0.0, dx.x);
    let width = max(plant.shape.x, 0.0001)
        * mix(0.8, 1.2, plant_random01(seed ^ 0x92u));
    let height = max(plant.root_height.w, 0.0001)
        * mix(0.84, 1.16, plant_random01(seed ^ 0x83u));
    var t = 0.0;
    var side = -1.0;
    if (leaf || billboard) {
        t = select(0.0, 1.0, corner >= 2u);
        side = select(-1.0, 1.0, (corner & 1u) != 0u);
    } else {
        t = select(0.0, 0.55, corner >= 2u);
        if (corner == 4u) {
            t = 1.0;
        }
        side = select(-1.0, 1.0, (corner & 1u) != 0u);
        if (corner == 4u) {
            side = 0.0;
        }
    }

    var horizontal = dx;
    var lateral = dz;
    if (billboard) {
        let towards = camera_world_position - plant.root_height.xyz;
        if (dot(towards.xz, towards.xz) > 1e-8) {
            horizontal = normalize(vec3f(towards.x, 0.0, towards.z));
            lateral = vec3f(-horizontal.z, 0.0, horizontal.x);
        }
    }
    let curve = plant.shape.y * t * t * height;
    var local = horizontal * curve + lateral * (side * width * select(
        1.0 - 0.7 * t, 1.0, leaf || billboard,
    ));
    local.y = height * t;
    let phase = plant.wind.w + variation * 6.28318530718
        + dot(plant.root_height.xz, vec2f(0.17, 0.23));
    let frequency = max(plant.wind.z, 0.0);
    let gust = sin(time_seconds * frequency * 0.37 + phase * 1.71);
    let wave = sin(time_seconds * frequency + phase) + plant.wind.y * gust;
    let wind_dir = normalize(vec3f(wind_direction.x, 0.0, wind_direction.z)
        + vec3f(1e-7, 0.0, 0.0));
    local += wind_dir * (plant.wind.x * wave * t * t / (1.0 + max(plant.shape.z, 0.0)));

    let rotation = normalize(plant.rotation);
    let position = plant.root_height.xyz + plant_quaternion_rotate(rotation, local);
    let normal = normalize(plant_quaternion_rotate(rotation, lateral));
    let tangent = normalize(plant_quaternion_rotate(rotation, horizontal));
    return ProceduralVertex(
        position,
        normal,
        vec2f(select(0.0, 1.0, side > 0.0), t),
        vec4f(tangent, 1.0),
    );
}
