// Punctual PCSS producer. Source radius is independent of attenuation range.
#import "common.wgsl"
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(1) @binding(0) var scene_depth: texture_depth_2d;
@group(1) @binding(1) var scene_normal: texture_2d<f32>;
@group(1) @binding(2) var point_atlas: texture_depth_2d;
@group(1) @binding(3) var point_cmp: sampler_comparison;
@group(1) @binding(4) var<uniform> local_params: vec4u; // light index, emitter radius bits, width, height

struct LocalMarch {
    @location(0) visibility: f32,
    @location(1) guide: vec2f,
}

// Same face bases as point_shadow_factor and POINT_FACE_AXES. Recompute
// the face for every disk tap so a finite emitter crosses cube seams.
fn local_atlas_depth(dir: vec3f, base: u32) -> f32 {
    let a = abs(dir);
    var face = 0u;
    var uv = vec2f(dir.z, dir.y) / max(a.x, 1e-5);
    if a.x >= a.y && a.x >= a.z {
        face = select(1u, 0u, dir.x > 0.0);
        uv.x *= select(-1.0, 1.0, dir.x > 0.0);
    } else if a.y >= a.z {
        face = select(3u, 2u, dir.y > 0.0);
        uv = vec2f(dir.x * select(-1.0, 1.0, dir.y > 0.0), dir.z) / max(a.y, 1e-5);
    } else {
        face = select(5u, 4u, dir.z > 0.0);
        uv = vec2f(dir.x * select(1.0, -1.0, dir.z > 0.0), dir.y) / max(a.z, 1e-5);
    }
    let tile = base + face;
    let tile_size = i32(textureDimensions(point_atlas).x / POINT_ATLAS_TILES);
    let origin = vec2i(i32(tile % POINT_ATLAS_TILES), i32(tile / POINT_ATLAS_TILES)) * tile_size;
    let pixel = clamp(vec2i((vec2f(0.5) + uv * vec2f(0.5, -0.5)) * f32(tile_size)),
        vec2i(0), vec2i(tile_size - 1));
    return textureLoad(point_atlas, origin + pixel, 0);
}

fn local_disk(i: u32, count: u32, angle: f32) -> vec2f {
    let t = f32(i) * 2.399963 + angle;
    return vec2f(cos(t), sin(t)) * sqrt((f32(i) + 0.5) / f32(count));
}

@fragment
fn fs_local_march(in: VsOut) -> LocalMarch {
    let full = vec2i(textureDimensions(scene_depth));
    let size = vec2f(local_params.zw);
    let p = min(vec2i(in.uv * vec2f(full)), full - vec2i(1));
    let uv = (vec2f(p) + 0.5) / vec2f(full);
    let z = textureLoad(scene_depth, p, 0);
    let pl = point_lights[local_params.x];
    let radius = bitcast<f32>(local_params.y);
    let neutral = LocalMarch(1.0, vec2f(-1.0, 0.0));
    if z >= 1.0 || pl.cone.z < 0.5 { return neutral; }
    let world = world_pos(uv, z);
    let normal = g1_normal_world(textureLoad(scene_normal, p, 0));
    let dp = world + normal * (pl.pos_radius.w / 512.0 * 1.5) - pl.pos_radius.xyz;
    let distance = length(dp);
    if distance <= 1e-5 || distance >= pl.pos_radius.w { return neutral; }
    let direction = dp / distance;
    if spot_factor(pl, -direction) <= 0.0 { return neutral; }
    let hard = point_shadow_factor(world, normal, pl, point_atlas, point_cmp);
    let base = u32(pl.cone.z) - 1u;
    let bias = pl.pos_radius.w * 0.004;
    let center_depth = local_atlas_depth(direction, base) * pl.pos_radius.w;
    if radius <= 0.0 {
        return LocalMarch(hard, vec2f(select(-1.0, distance - center_depth,
            center_depth < distance - bias), 0.0));
    }
    let up = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(direction.y) > 0.95);
    let tangent = normalize(cross(up, direction));
    let bitangent = cross(direction, tangent);
    let search = min(radius / max(distance, 1e-4), 0.35);
    var blocker_sum = 0.0;
    var blockers = 0.0;
    if center_depth < distance - bias {
        blocker_sum += center_depth;
        blockers += 1.0;
    }
    for (var i = 0u; i < 8u; i++) {
        let disk = local_disk(i, 8u, 0.0) * search;
        let ray = normalize(direction + tangent * disk.x + bitangent * disk.y);
        let stored = local_atlas_depth(ray, base) * pl.pos_radius.w;
        if stored < distance - bias {
            blocker_sum += stored;
            blockers += 1.0;
        }
    }
    if blockers <= 0.0 { return LocalMarch(hard, vec2f(-1.0, 0.0)); }
    let blocker = blocker_sum / blockers;
    let gap = max(distance - blocker, 0.0);
    let penumbra = radius * gap / max(blocker, 1e-3);
    let angular = min(penumbra / distance, 0.35);
    let angle = hash12(vec2f(p) + frame.shadows.y * vec2f(0.37, 0.91)) * 6.2831853;
    var vis = hard;
    if angular * 256.0 >= 0.5 {
        var sum = 0.0;
        for (var i = 0u; i < 12u; i++) {
            let disk = local_disk(i, 12u, angle) * angular;
            let ray = normalize(direction + tangent * disk.x + bitangent * disk.y);
            let stored = local_atlas_depth(ray, base) * pl.pos_radius.w;
            sum += select(0.0, 1.0, stored >= distance - bias);
        }
        vis = sum / 12.0;
    }
    let half_height = frame.fog.z * select(linear_depth(z), 1.0, frame.gi_accum.w > 0.5);
    let radius_px = penumbra * size.y / max(2.0 * half_height, 1e-5);
    return LocalMarch(vis, vec2f(min(gap, 65504.0), clamp(radius_px, 0.0, 32.0)));
}
