// Частицы: CPU сортирует записи всех систем back-to-front, GPU рисует один
// instanced-draw. Alpha и additive используют premultiplied output; additive
// возвращает alpha=0 и потому не аттенуирует уже записанный фон.
//
// Hot-air — отдельная стадия после volumetric_fog: scene_color содержит grab
// сцены, fogged остаётся attachment. Сам attachment не сэмплируется.

#import "common.wgsl"

@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

@group(1) @binding(0) var<storage, read> particles: array<Particle>;
@group(1) @binding(1) var<storage, read> systems: array<ParticleSystem>;
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var scene_color: texture_2d<f32>;

struct ParticleSystem {
    // x = albedo layer, y = soft depth, z = mode (0 alpha, 1 additive,
    // 2 distortion), w = normal layer.
    layers: vec4f,
    // xy = flipbook tiles, z = distortion strength, w = distortion mask layer.
    anim: vec4f,
    // x = visible, y = normal strength, z = flow strength, w = flow layer.
    flags: vec4f,
};

struct Particle {
    pos_size: vec4f, // xyz позиция (мир), w размер
    color: vec4f,    // rgba линейный
    misc: vec4f,     // x угол, y растяжка, zw скорость (view-space xy)
    anim: vec4f,     // x flipbook frame, y system index, z lifetime 0..1, w reserved
};

struct VsIn {
    @location(0) corner: vec2f, // квадрат ±0.5
};

struct ParticleVsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) tangent: vec3f,
    @location(3) bitangent: vec3f,
    @location(4) normal: vec3f,
    @location(5) @interpolate(flat) system: u32,
    @location(6) @interpolate(flat) flipbook_frame: f32,
    @location(7) @interpolate(flat) lifetime_t: f32,
};

fn vs_particles_impl(in: VsIn, ii: u32, distortion_pass: bool) -> ParticleVsOut {
    let p = particles[ii];
    let system_index = u32(p.anim.y + 0.5);
    var out: ParticleVsOut;
    out.pos = vec4f(0.0, 0.0, 2.0, 1.0);
    out.uv = vec2f(0.0);
    out.color = vec4f(0.0);
    out.tangent = vec3f(1.0, 0.0, 0.0);
    out.bitangent = vec3f(0.0, 1.0, 0.0);
    out.normal = vec3f(0.0, 0.0, 1.0);
    out.system = system_index;
    out.flipbook_frame = p.anim.x;
    out.lifetime_t = 0.0;
    if (system_index >= arrayLength(&systems)) {
        return out;
    }
    let system = systems[system_index];
    let is_distortion = system.layers.z > 1.5;
    if (system.flags.x < 0.5 || is_distortion != distortion_pass) {
        // Все вершины совпадают: degenerate quad без rasterization.
        return out;
    }

    out.lifetime_t = p.anim.z;
    // Поворот квада в плоскости экрана.
    var c = in.corner;
    let srot = sin(p.misc.x);
    let crot = cos(p.misc.x);
    c = vec2f(c.x * crot - c.y * srot, c.x * srot + c.y * crot);

    let right = frame.inv_view[0].xyz;
    let up = frame.inv_view[1].xyz;
    var xdir = right;
    var size_x = p.pos_size.w;
    let speed = length(p.misc.zw);
    if (p.misc.y > 0.0 && speed > 1e-5) {
        let vw = vec4f(p.misc.z, p.misc.w, 0.0, 0.0);
        let vworld = (frame.inv_view * vw).xyz;
        let len = length(vworld);
        if (len > 1e-6) {
            xdir = vworld / len;
            size_x *= 1.0 + p.misc.y * speed;
        }
    }
    let world = p.pos_size.xyz + xdir * (c.x * size_x) + up * (c.y * p.pos_size.w);
    let normal = normalize(frame.inv_view[2].xyz);
    let tangent = normalize(xdir - normal * dot(xdir, normal));

    out.pos = frame.view_proj * vec4f(world, 1.0);
    // corner.y растёт вверх, а V текстуры — вниз от её верхнего левого угла.
    out.uv = vec2f(in.corner.x + 0.5, 0.5 - in.corner.y);
    out.color = p.color;
    out.tangent = tangent;
    // V растёт вниз: и bitangent обязан смотреть вниз для +Y normal-карты.
    out.bitangent = -normalize(cross(normal, tangent));
    out.normal = normal;
    return out;
}

@vertex
fn vs_particles(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleVsOut {
    return vs_particles_impl(in, ii, false);
}

@vertex
fn vs_particles_distortion(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleVsOut {
    return vs_particles_impl(in, ii, true);
}

fn particle_uv(uv: vec2f, frame_index: f32, tiles: vec2f) -> vec2f {
    let frame_count = tiles.x * tiles.y;
    let f = clamp(floor(frame_index), 0.0, frame_count - 1.0);
    let col = f - tiles.x * floor(f / tiles.x);
    let row = floor(f / tiles.x);
    let cell = vec2f(col, row);
    let lo = cell / tiles;
    let hi = (cell + vec2f(1.0)) / tiles;
    // Level 0 + полтекселя: соседние кадры не смешиваются на границе atlas.
    let inset = 0.5 / vec2f(textureDimensions(material_tex));
    return clamp((cell + uv) / tiles, lo + inset, hi - inset);
}

fn soft_coverage(pos: vec4f, alpha: f32, soft: f32) -> f32 {
    var result = alpha;
    if (soft > 0.0) {
        let uv = pos.xy / pos.w * vec2f(0.5, -0.5) + vec2f(0.5);
        if (all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0))) {
            let d = textureLoad(g_depth, vec2i(uv * vec2f(textureDimensions(g_depth))), 0);
            if (d < 1.0) {
                let frag_lin = linear_depth(pos.z / pos.w);
                let scene_lin = linear_depth(d);
                result *= clamp((scene_lin - frag_lin) / soft, 0.0, 1.0);
            }
        }
    }
    return result;
}

@fragment
fn fs_particles(in: ParticleVsOut) -> @location(0) vec4f {
    let system = systems[in.system];
    let flow_layer = i32(system.flags.w + 0.5);
    let flow_enabled = flow_layer > 0 && system.flags.z > 0.0;
    var uv0 = particle_uv(in.uv, in.flipbook_frame, system.anim.xy);
    var uv1 = uv0;
    var flow_blend = 0.0;
    if (flow_enabled) {
        let flow = textureSampleLevel(
            material_data_tex,
            material_sampler,
            in.uv,
            flow_layer,
            0.0,
        ).rg * 2.0 - 1.0;
        let phase0 = fract(in.lifetime_t);
        let phase1 = fract(in.lifetime_t + 0.5);
        // Центрированные фазы + треугольный crossfade скрывают сброс потока;
        // particle_uv удерживает обе фазы внутри текущей ячейки атласа.
        uv0 = particle_uv(
            in.uv - flow * (phase0 - 0.5) * system.flags.z,
            in.flipbook_frame,
            system.anim.xy,
        );
        uv1 = particle_uv(
            in.uv - flow * (phase1 - 0.5) * system.flags.z,
            in.flipbook_frame,
            system.anim.xy,
        );
        flow_blend = abs(phase0 * 2.0 - 1.0);
    }
    var color = textureSampleLevel(
        material_tex,
        material_sampler,
        uv0,
        i32(system.layers.x + 0.5),
        0.0,
    );
    if (flow_enabled) {
        let color1 = textureSampleLevel(
            material_tex,
            material_sampler,
            uv1,
            i32(system.layers.x + 0.5),
            0.0,
        );
        color = mix(color, color1, flow_blend);
    }
    color *= in.color;

    let normal_layer = i32(system.layers.w + 0.5);
    if (normal_layer > 0) {
        var map_n = textureSampleLevel(material_data_tex, material_sampler, uv0, normal_layer, 0.0).xyz * 2.0 - 1.0;
        if (flow_enabled) {
            let map_n1 = textureSampleLevel(material_data_tex, material_sampler, uv1, normal_layer, 0.0).xyz * 2.0 - 1.0;
            map_n = mix(map_n, map_n1, flow_blend);
        }
        let shaped = normalize(vec3f(map_n.xy * system.flags.y, map_n.z));
        let tbn = mat3x3f(
            normalize(in.tangent),
            normalize(in.bitangent),
            normalize(in.normal),
        );
        let n = normalize(tbn * shaped);
        let sun = max(dot(n, normalize(frame.sun_dir.xyz)), 0.0);
        let hemi = n.y * 0.5 + 0.5;
        let ambient = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, hemi);
        let light = ambient + frame.sun_color.rgb * frame.sun_dir.w * sun;
        color = vec4f(color.rgb * light, color.a);
    }

    let alpha = soft_coverage(in.pos, color.a, system.layers.y);
    // Additive (mode 1): тот же premultiplied rgb, но dst не аттенуируется.
    let out_alpha = select(alpha, 0.0, system.layers.z > 0.5);
    return vec4f(color.rgb * alpha, out_alpha);
}

@fragment
fn fs_particles_distortion(in: ParticleVsOut) -> @location(0) vec4f {
    let system = systems[in.system];
    let uv = particle_uv(in.uv, in.flipbook_frame, system.anim.xy);
    let normal_layer = i32(system.layers.w + 0.5);
    let sampled_normal = textureSampleLevel(material_data_tex, material_sampler, uv, normal_layer, 0.0).xy * 2.0 - 1.0;
    // Без normal-карты hot-air нейтрален, а не смещается белым слоем (1,1).
    let normal_xy = select(vec2f(0.0), sampled_normal, normal_layer > 0);
    let mask_layer = i32(system.anim.w + 0.5);
    let mask = textureSampleLevel(material_data_tex, material_sampler, in.uv, mask_layer, 0.0).r;
    let coverage = soft_coverage(in.pos, in.color.a * mask, system.layers.y);

    let screen_uv = in.pos.xy * frame.viewport.zw;
    let aspect = vec2f(frame.viewport.y / frame.viewport.x, 1.0);
    let offset = normal_xy * system.anim.z * aspect;
    let sample_uv = clamp(screen_uv + offset, vec2f(0.0), vec2f(1.0));
    let distorted = textureSampleLevel(scene_color, material_sampler, sample_uv, 0.0).rgb;
    return vec4f(distorted * coverage, coverage);
}
