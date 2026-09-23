// Froxel-рассеяние тумана (compute, Flax-стиль): сетка (экран/16)×64 срезов,
// Z линеен по view-глубине [near, far]. rgb = коэффициент inscatter,
// a = экстинкция (плотность). Высотный профиль: exp(-y·falloff).

#import "common.wgsl"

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
            let idx = cascade_index(view_z);
            let pos = frame.csm[idx] * vec4f(world, 1.0);
            // v = 0.5 − 0.5·ndc.y (строка 0 атласа = light-ndc y=+1), как в
            // project_to_uv — иначе атлас читается зеркально по вертикали.
            let uv_tile = vec2f(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5) * 0.5
                + cascade_tile(idx);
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
                scatter += pl.color.rgb
                    * (point_light_falloff(dist, pl.pos_radius.w) / (3.14159265 * dist * dist));
            }
        }
    }

    textureStore(volume, vec3i(gid), vec4f(scatter * density, density));
}
