// Froxel-рассеяние тумана (compute, Flax-стиль): сетка (экран/16)×64 срезов,
// Z линеен по view-глубине [near, far]. rgb = коэффициент inscatter,
// a = экстинкция (плотность). Высотный профиль: exp(-y·falloff).

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,      // time, debug_view, exposure, num_point_lights
    misc: vec4f,        // near, far, aspect, shadow_debug
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,
    fog: vec4f,         // density, height_falloff, tan_half_fov, 0
    post: vec4f,        // cas_strength, ssr, 0, 0
}

struct PointLight {
    pos_radius: vec4f,
    color: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(1) @binding(0) var volume: texture_storage_3d<rgba16float, write>;
@group(1) @binding(1) var shadow_atlas: texture_depth_2d;
@group(1) @binding(2) var shadow_sampler: sampler_comparison;

@compute @workgroup_size(4, 4, 4)
fn cs_froxel(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(volume);
    if (gid.x >= dims.x || gid.y >= dims.y || gid.z >= dims.z) {
        return;
    }

    let near = frame.misc.x;
    let far = frame.misc.y;
    let slices = f32(dims.z);

    // UV в текстурной ориентации (v вниз — согласовано с apply-пассом).
    let uv = (vec2f(gid.xy) + vec2f(0.5)) / vec2f(dims.xy);
    let ndc_y = 1.0 - uv.y * 2.0;
    let view_z = near + (uv.y * 0.0 + f32(gid.z) + 0.5) / slices * (far - near);

    // Мировая позиция центра фрокселя (луч через xy экрана).
    let tan_half = frame.fog.z;
    let view = vec3f(
        ((uv.x * 2.0 - 1.0) * tan_half * frame.misc.z) * view_z,
        ndc_y * tan_half * view_z,
        -view_z,
    );
    let world = (frame.inv_view * vec4f(view, 1.0)).xyz;

    // Высотный профиль плотности (земля на y=0).
    let density = frame.fog.x * exp(-max(world.y, 0.0) * frame.fog.y);

    var scatter = vec3f(0.0);
    if (density > 1e-6) {
        // Солнце с каскадными тенями (выбор каскада по view-дистанции).
        if (frame.sun_dir.w > 0.0) {
            var idx = 3;
            if (view_z <= frame.csm_splits.x) { idx = 0; }
            else if (view_z <= frame.csm_splits.y) { idx = 1; }
            else if (view_z <= frame.csm_splits.z) { idx = 2; }

            var vp = frame.csm[0];
            if (idx == 1) { vp = frame.csm[1]; }
            if (idx == 2) { vp = frame.csm[2]; }
            if (idx == 3) { vp = frame.csm[3]; }
            var tile = vec2f(0.0);
            if (idx == 1) { tile = vec2f(0.5, 0.0); }
            if (idx == 2) { tile = vec2f(0.0, 0.5); }
            if (idx == 3) { tile = vec2f(0.5, 0.5); }

            let pos = vp * vec4f(world, 1.0);
            let uv_tile = (pos.xy * 0.5 + 0.5) * 0.5 + tile;
            let z_ref = pos.z + 0.0015;
            let shadow = textureSampleCompareLevel(shadow_atlas, shadow_sampler, uv_tile, z_ref);

            // Изотропная фаза (HG с g=0 усредняет солнце на 0.25).
            scatter += frame.sun_color.rgb * frame.sun_dir.w * 0.25 * shadow;
        }

        // Полусферный ambient.
        scatter += mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, 0.5);

        // Точечные света (квадратичное затухание).
        let count = i32(frame.params.w + 0.5);
        for (var i = 0; i < count; i++) {
            let pl = point_lights[i];
            let to_light = pl.pos_radius.xyz - world;
            let dist = length(to_light);
            if (dist < pl.pos_radius.w) {
                let x = 1.0 - pow(dist / pl.pos_radius.w, 2.0);
                scatter += pl.color.rgb * (x * x / (3.14159265 * dist * dist));
            }
        }
    }

    textureStore(volume, vec3i(gid), vec4f(scatter * density, density));
}
