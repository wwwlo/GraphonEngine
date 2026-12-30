// Deterministic, event-driven scatter generation into canonical 336-byte Object records.
// No frame/camera dependency; thread scheduling cannot affect an object's identity.
#import "objects.wgsl"

struct ScatterTile {
    id_seed_version: vec4u,     // tile ID low/high, seed, generation
    slots: vec4u,               // global candidate first, candidate count, variant first/count
    surface: vec4u,             // mode: 0 plane, 1 heightmap, 2 triangles; first triangle, count, flags
    origin_extent: vec4f,       // world origin X/Z; X/Z extents
    height_slope: vec4f,        // world height min/max; slope min/max cosines
    scale_yaw: vec4f,           // scale min/max; yaw min/max (radians)
    density_wind: vec4f,        // probability [0..1], wind strength/frequency, vertical offset
    mask_uv: vec4f,             // UV origin, UV extent for height/density/exclusion maps
};
struct ScatterVariant {
    indices: vec4u,             // template index, material/mesh variant, reserved, reserved
    weights: vec4f,             // cumulative normalized weight, reserved
};
struct ScatterTriangle {
    a: vec4f,                   // XYZ position, cumulative area
    b: vec4f,
    c: vec4f,
};
struct GenerateParams {
    candidates: u32,
    first_object: u32,
    tile_count: u32,
    mode: u32,                  // 0 = regenerate; 1 = settle previous transform
    first_candidate: u32,       // first slot for this dirty tile's dispatch
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};
@group(0) @binding(0) var<storage, read> tiles: array<ScatterTile>;
@group(0) @binding(1) var<storage, read> templates: array<Object>;
@group(0) @binding(2) var<storage, read_write> objects: array<Object>;
@group(0) @binding(3) var<storage, read> triangles: array<ScatterTriangle>;
@group(0) @binding(4) var<storage, read> variants: array<ScatterVariant>;
@group(0) @binding(5) var<storage, read_write> counters: array<atomic<u32>>;
@group(0) @binding(6) var<uniform> cfg: GenerateParams;
@group(0) @binding(7) var heightmap: texture_2d<f32>;
@group(0) @binding(8) var masks: texture_2d_array<f32>;
// Original movement flags are saved on generation so camera-only culling
// never destroys the template movement / Hi-Z safety state.
@group(0) @binding(9) var<storage, read_write> original_movement: array<f32>;

// Integer-only hash, reproducible on all WGSL implementations.
fn mix32(value: u32) -> u32 {
    var x = value ^ (value >> 16u);
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}
fn random01(value: u32) -> f32 {
    return f32(value >> 8u) * (1.0 / 16777216.0);
}
fn tile_for_candidate(candidate: u32) -> u32 {
    var begin = 0u;
    var end = min(cfg.tile_count, arrayLength(&tiles));
    loop {
        if (begin >= end) { break; }
        let middle = begin + (end - begin) / 2u;
        let tile = tiles[middle];
        if (candidate < tile.slots.x) {
            end = middle;
        } else if (candidate >= tile.slots.x + tile.slots.y) {
            begin = middle + 1u;
        } else {
            return middle;
        }
    }
    return cfg.tile_count;
}
fn sample_height(uv: vec2f) -> f32 {
    let dim = textureDimensions(heightmap);
    let at = vec2i(clamp(uv * vec2f(dim), vec2f(0.0), vec2f(dim - vec2u(1u))));
    return textureLoad(heightmap, at, 0).r;
}
fn mask_value(uv: vec2f, layer: i32) -> vec4f {
    let dim = textureDimensions(masks);
    let at = vec2i(clamp(uv * vec2f(dim.xy), vec2f(0.0), vec2f(dim.xy - vec2u(1u))));
    return textureLoad(masks, at, layer, 0);
}
fn height_and_normal(tile: ScatterTile, uv: vec2f, r: vec2f) -> vec4f {
    if (tile.surface.x == 0u) {
        return vec4f(0.0, 1.0, 0.0, tile.density_wind.w);
    }
    if (tile.surface.x == 1u) {
        let atlas = tile.mask_uv.xy + uv * tile.mask_uv.zw;
        let size = textureDimensions(heightmap);
        let step = vec2f(1.0) / vec2f(size);
        let h = sample_height(atlas);
        let hx = sample_height(atlas + vec2f(step.x, 0.0)) - sample_height(atlas - vec2f(step.x, 0.0));
        let hz = sample_height(atlas + vec2f(0.0, step.y)) - sample_height(atlas - vec2f(0.0, step.y));
        let height_span = tile.height_slope.y - tile.height_slope.x;
        let normal = normalize(vec3f(-hx * height_span / max(tile.origin_extent.z * step.x * 2.0, 1e-5), 1.0, -hz * height_span / max(tile.origin_extent.w * step.y * 2.0, 1e-5)));
        return vec4f(normal, tile.density_wind.w + mix(tile.height_slope.x, tile.height_slope.y, h));
    }
    // CDF sampling of mesh triangles; area-weighted and independent of dispatch order.
    if (tile.surface.x == 2u && tile.surface.z != 0u) {
        let start = tile.surface.y;
        let end = start + tile.surface.z;
        if (end > arrayLength(&triangles)) { return vec4f(0.0); }
        let total = triangles[end - 1u].a.w;
        let area_pick = r.x * total;
        var low = start;
        var high = end;
        loop {
            if (low >= high) { break; }
            let mid = low + (high - low) / 2u;
            if (area_pick > triangles[mid].a.w) { low = mid + 1u; }
            else { high = mid; }
        }
        let tri = triangles[min(low, end - 1u)];
        // The triangle's chosen point is reconstructed in the caller.
        let n = normalize(cross(tri.b.xyz - tri.a.xyz, tri.c.xyz - tri.a.xyz));
        return vec4f(n, f32(min(low, end - 1u)));
    }
    return vec4f(0.0);
}

// SG instanced draws use per-slot GPU index lists without GPU count readback.
// A rejected slot therefore has to be degenerate even if the SG vertex
// shader does not test the PBR culling flags. All raster passes (depth,
// shadow, forward and velocity) then observe the same zero-area primitive.
fn disabled_candidate(input: Object) -> Object {
    var obj = input;
    obj.params2.z = 1.0;
    obj.params2.w = 0.0;
    obj.bounds.w = 0.0;
    obj.model = mat4x4f(
        vec4f(0.0), vec4f(0.0), vec4f(0.0), vec4f(0.0, 0.0, 0.0, 1.0)
    );
    obj.prev_model = obj.model;
    return obj;
}

@compute @workgroup_size(64)
fn cs_scatter_generate(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= cfg.candidates) { return; }
    let candidate = cfg.first_candidate + gid.x;
    let ti = tile_for_candidate(candidate);
    if (ti >= cfg.tile_count) {
        atomicAdd(&counters[1], 1u);
        return;
    }
    let tile = tiles[ti];
    let local = candidate - tile.slots.x;
    let dest = cfg.first_object + candidate;
    if (dest >= arrayLength(&objects)) {
        atomicAdd(&counters[1], 1u);
        return;
    }
    if (cfg.mode == 1u) {
        objects[dest].prev_model = objects[dest].model;
        return;
    }
    let seed = mix32(tile.id_seed_version.x ^ mix32(tile.id_seed_version.y) ^ mix32(tile.id_seed_version.z) ^ mix32(local));
    let r0 = random01(mix32(seed ^ 0x01u));
    let r1 = random01(mix32(seed ^ 0x02u));
    let r2 = random01(mix32(seed ^ 0x03u));
    let r3 = random01(mix32(seed ^ 0x04u));
    let r4 = random01(mix32(seed ^ 0x05u));
    let r5 = random01(mix32(seed ^ 0x06u));
    let r6 = random01(mix32(seed ^ 0x07u));
    let uv = vec2f(r0, r1);
    let atlas = tile.mask_uv.xy + uv * tile.mask_uv.zw;
    var density = clamp(tile.density_wind.x, 0.0, 1.0);
    if ((tile.surface.w & 1u) != 0u) {
        density *= clamp(mask_value(atlas, 0).r, 0.0, 1.0);
    }
    if ((tile.surface.w & 2u) != 0u) {
        density *= 1.0 - clamp(mask_value(atlas, 1).r, 0.0, 1.0);
    }
    let available = tile.slots.w > 0u
        && tile.slots.z < arrayLength(&variants)
        && tile.slots.z + tile.slots.w <= arrayLength(&variants);
    var variant_idx = tile.slots.z;
    if (available) {
        let choice = r5;
        for (var vi = 0u; vi < tile.slots.w; vi += 1u) {
            variant_idx = tile.slots.z + vi;
            if (choice <= variants[variant_idx].weights.x) { break; }
        }
    }
    if (!available) { atomicAdd(&counters[1], 1u); return; }
    let variant = variants[variant_idx];
    if (variant.indices.x >= arrayLength(&templates)) {
        atomicAdd(&counters[1], 1u);
        return;
    }
    var obj = templates[variant.indices.x];
    // All candidate paths, including density/slope rejects, retain their
    // original movement state for the next camera-visibility pass.
    original_movement[candidate] = obj.params5.x;
    // Inactive candidates retain a safe canonical record, never a stale mesh.
    if (r2 > density) {
        // Inactive candidates are degenerate even in Shader Graph draw lists.
        objects[dest] = disabled_candidate(obj);
        return;
    }

    var pos = vec3f(
        tile.origin_extent.x + uv.x * tile.origin_extent.z,
        tile.density_wind.w,
        tile.origin_extent.y + uv.y * tile.origin_extent.w
    );
    var normal = vec3f(0.0, 1.0, 0.0);
    if (tile.surface.x == 1u) {
        let sample = height_and_normal(tile, uv, vec2f(r3, r4));
        normal = sample.xyz;
        pos.y = sample.w;
    } else if (tile.surface.x == 2u) {
        let sample = height_and_normal(tile, uv, vec2f(r3, r4));
        if (length(sample.xyz) < 0.5) {
            objects[dest] = disabled_candidate(obj);
            return;
        }
        let tri = triangles[u32(sample.w)];
        let a = sqrt(r0);
        pos = (1.0 - a) * tri.a.xyz + a * ((1.0 - r1) * tri.b.xyz + r1 * tri.c.xyz);
        normal = normalize(sample.xyz);
        pos.y += tile.density_wind.w;
    }
    // slope bounds expressed as cosines: max slope -> lower cosine.
    let slope_cos = clamp(dot(normal, vec3f(0.0, 1.0, 0.0)), -1.0, 1.0);
    if (pos.y < tile.height_slope.x || pos.y > tile.height_slope.y
        || slope_cos < tile.height_slope.w || slope_cos > tile.height_slope.z) {
        objects[dest] = disabled_candidate(obj);
        return;
    }
    let scale = mix(tile.scale_yaw.x, tile.scale_yaw.y, r4);
    let yaw = mix(tile.scale_yaw.z, tile.scale_yaw.w, r3);
    let tangent = normalize(cross(select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(normal.z) > 0.9), normal));
    let bitangent = cross(normal, tangent);
    let axis_x = tangent * cos(yaw) + bitangent * sin(yaw);
    let axis_z = cross(axis_x, normal);
    let model = mat4x4f(
        vec4f(axis_x * scale, 0.0), vec4f(normal * scale, 0.0),
        vec4f(axis_z * scale, 0.0), vec4f(pos, 1.0)
    );
    // The Object matrix layout must remain identical in every render pass.
    obj.model = model;
    obj.normal_mat = mat4x4f(vec4f(axis_x,0.0),vec4f(normal,0.0),vec4f(axis_z,0.0),vec4f(0.0,0.0,0.0,obj.normal_mat[3].w));
    obj.prev_model = model;
    // Previous slots are valid only when the host explicitly proves that
    // tile identity and candidate addresses were preserved across frames.
    if (cfg._pad0 != 0u) { obj.prev_model = objects[dest].model; }
    let local_center = templates[variant.indices.x].bounds.xyz;
    let local_radius = templates[variant.indices.x].bounds.w;
    obj.bounds = vec4f((model * vec4f(local_center, 1.0)).xyz, local_radius * scale);
    // params4.w is a 24-bit object-id hash used by RT/TAA history. Do not
    // overwrite params6.w: that bit pattern encodes reflection-probe policy.
    let stable_hash = (mix32(seed ^ variant.indices.y) & 0x00ffffffu) | 1u;
    obj.params4.w = bitcast<f32>(stable_hash);
    objects[dest] = obj;
    atomicAdd(&counters[0], 1u);
}
