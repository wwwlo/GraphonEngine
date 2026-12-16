// Camera-only conservative hierarchy for GPU-resident procedural Scatter.
// Tile bounds are derived from the validated generation descriptor. The
// canonical Object and its original movement flag are never used as shadow
// visibility, so off-camera scatter continues casting independent shadows.
#import "objects.wgsl"

struct ScatterTile {
    id_seed_version: vec4u,
    slots: vec4u,
    surface: vec4u,
    origin_extent: vec4f,
    height_slope: vec4f,
    scale_yaw: vec4f,
    density_wind: vec4f,
    mask_uv: vec4f,
};
struct ScatterVariant {
    indices: vec4u,
    weights: vec4f,
};
struct VisibilityParams {
    view_proj: mat4x4f,
    counts: vec4u, // tile_count, candidate_count, first_object, max_workgroups_x
};
@group(0) @binding(0) var<storage, read_write> objects: array<Object>;
@group(0) @binding(1) var<storage, read> tiles: array<ScatterTile>;
@group(0) @binding(2) var<storage, read> variants: array<ScatterVariant>;
@group(0) @binding(3) var<storage, read> templates: array<Object>;
@group(0) @binding(4) var<storage, read> original_movement: array<f32>;
@group(0) @binding(5) var<storage, read_write> tile_state: array<u32>;
@group(0) @binding(6) var<uniform> cfg: VisibilityParams;

const WORKGROUP: u32 = 64u;
fn flat_index(gid: vec3u) -> u32 {
    return gid.x + gid.y * cfg.counts.w * WORKGROUP;
}

fn row(m: mat4x4f, r: u32) -> vec4f {
    return vec4f(m[0][r], m[1][r], m[2][r], m[3][r]);
}

// 1 = must test instances, 0 = entire tile lies outside this camera.
// NaN, huge coordinates, dynamic wind and unbounded vertex modifiers fail open.
fn tile_visible(tile: ScatterTile) -> u32 {
    if (tile.surface.x > 1u || abs(tile.density_wind.y) > 0.0 ||
        abs(tile.density_wind.z) > 0.0 || tile.slots.w == 0u ||
        tile.slots.z > arrayLength(&variants) ||
        tile.slots.w > arrayLength(&variants) - tile.slots.z ||
        !(tile.scale_yaw.y >= 0.0 && tile.scale_yaw.y < 3e30 &&
          tile.origin_extent.z >= 0.0 && tile.origin_extent.w >= 0.0 &&
          tile.height_slope.y >= tile.height_slope.x)) {
        return 1u;
    }
    var padding = 0.0;
    for (var v = 0u; v < tile.slots.w; v += 1u) {
        let variant = variants[tile.slots.z + v];
        if (variant.indices.x >= arrayLength(&templates) ||
            variant.indices.z != 0u || variant.indices.w != 0u) {
            return 1u;
        }
        let obj = templates[variant.indices.x];
        // Non-PBR, Shader Graph, pass-only and dynamic instances need a
        // separately proven bound; leave the tile visible.
        if (obj.params2.z > 0.5 || obj.params5.x > 0.5 || !(obj.bounds.w >= 0.0) ||
            any(!(abs(obj.bounds.xyz) < vec3f(3e30))) ||
            !(obj.bounds.w < 3e30)) {
            return 1u;
        }
        padding = max(padding, (length(obj.bounds.xyz) + obj.bounds.w) * tile.scale_yaw.y);
    }
    let center = vec3f(
        tile.origin_extent.x + tile.origin_extent.z * 0.5,
        (tile.height_slope.x + tile.height_slope.y) * 0.5,
        tile.origin_extent.y + tile.origin_extent.w * 0.5
    );
    let half_size = vec3f(
        tile.origin_extent.z * 0.5,
        (tile.height_slope.y - tile.height_slope.x) * 0.5,
        tile.origin_extent.w * 0.5
    );
    let radius = length(half_size) + padding + 0.001 * max(1.0, length(center));
    if (any(!(abs(center) < vec3f(3e30))) ||
        !(radius >= 0.0 && radius < 3e30)) {
        return 1u;
    }

    let m = cfg.view_proj;
    let r0 = row(m, 0u);
    let r1 = row(m, 1u);
    let r2 = row(m, 2u);
    let r3 = row(m, 3u);
    let planes = array<vec4f, 6>(r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2);
    for (var p = 0u; p < 6u; p += 1u) {
        let plane = planes[p];
        let normal_len = length(plane.xyz);
        let distance = dot(plane.xyz, center) + plane.w;
        if (!(normal_len > 0.0 && normal_len < 3e30 &&
              abs(distance) < 3e30)) {
            return 1u;
        }
        if (distance < -radius * normal_len) {
            return 0u;
        }
    }
    return 1u;
}

fn candidate_tile(candidate: u32) -> u32 {
    var low = 0u;
    var high = min(cfg.counts.x, arrayLength(&tiles));
    loop {
        if (low >= high) { break; }
        let mid = low + (high - low) / 2u;
        let tile = tiles[mid];
        if (candidate < tile.slots.x) {
            high = mid;
        } else if (candidate - tile.slots.x >= tile.slots.y) {
            low = mid + 1u;
        } else {
            return mid;
        }
    }
    return cfg.counts.x;
}

@compute @workgroup_size(64)
fn cs_classify_tiles(@builtin(global_invocation_id) gid: vec3u) {
    let index = flat_index(gid);
    if (index >= cfg.counts.x || index >= arrayLength(&tile_state)) {
        return;
    }
    tile_state[index] = tile_visible(tiles[index]);
}

@compute @workgroup_size(64)
fn cs_apply_tile_visibility(@builtin(global_invocation_id) gid: vec3u) {
    let candidate = flat_index(gid);
    let object_index = cfg.counts.z + candidate;
    if (candidate >= cfg.counts.y || candidate >= arrayLength(&original_movement) ||
        object_index >= arrayLength(&objects)) {
        return;
    }
    let tile = candidate_tile(candidate);
    // If metadata cannot be proven complete, restore original movement.
    let rejected = tile < cfg.counts.x &&
        tile < arrayLength(&tile_state) && tile_state[tile] == 0u;
    objects[object_index].params5.x =
        select(original_movement[candidate], -1.0, rejected);
}
