// Частицы: CPU сортирует записи всех систем back-to-front, GPU сохраняет
// порядок одним instanced-draw либо последовательными material/variant runs. Alpha и additive используют premultiplied output; additive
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
    // x = depth write, y = cast shadows, z = motion vectors, w = alpha cutoff.
    variants: vec4f,
    // x = hashed alpha, yzw reserved.
    hashing: vec4f,
};

struct Particle {
    pos_size: vec4f, // xyz позиция (мир), w размер
    color: vec4f,    // rgba линейный
    misc: vec4f,     // x угол, y растяжка, zw скорость (view-space xy)
    anim: vec4f,     // x flipbook frame, y system index, z lifetime 0..1, w reserved
    prev_pos: vec4f, // xyz центр квада в прошлом кадре
    prev_axis_x: vec4f, // xyz world offset единичного corner.x, уже с size/rot/stretch
    prev_axis_y: vec4f, // xyz world offset единичного corner.y и прошлым camera basis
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
    @location(8) clip_now: vec4f,
    @location(9) prev_clip: vec4f,
    @location(10) world: vec3f,
    @location(11) @interpolate(flat) rain: u32,
};

fn vs_particles_impl(in: VsIn, ii: u32, distortion_pass: bool) -> ParticleVsOut {
    let p = particles[ii];
    let system_index = u32(p.anim.y + 0.5);
    var out: ParticleVsOut;
    out.pos = vec4f(0.0, 0.0, 2.0, 1.0);
    out.clip_now = out.pos;
    out.prev_clip = out.pos;
    out.world = vec3f(0.0);
    out.rain = select(0u, 1u, p.misc.y < 0.0);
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
    // Negative stretch selects rain ribbons with a perpendicular width axis.
    var ydir = up;
    if (p.misc.y != 0.0 && speed > 1e-5) {
        let vw = vec4f(p.misc.z, p.misc.w, 0.0, 0.0);
        let vworld = (frame.inv_view * vw).xyz;
        let len = length(vworld);
        if (len > 1e-6) {
            xdir = vworld / len;
            size_x *= 1.0 + abs(p.misc.y) * speed;
            if (p.misc.y < 0.0) {
                ydir = normalize(cross(frame.inv_view[2].xyz, xdir));
            }
        }
    }
    let world = p.pos_size.xyz + xdir * (c.x * size_x) + ydir * (c.y * p.pos_size.w);
    let normal = normalize(frame.inv_view[2].xyz);
    let tangent = normalize(xdir - normal * dot(xdir, normal));

    out.pos = frame.view_proj * vec4f(world, 1.0);
    out.world = world;
    out.clip_now = out.pos;
    out.prev_clip = out.pos;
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
fn vs_particles_motion(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleVsOut {
    var out = vs_particles_impl(in, ii, false);
    let p = particles[ii];
    let previous_world = p.prev_pos.xyz
        + p.prev_axis_x.xyz * in.corner.x
        + p.prev_axis_y.xyz * in.corner.y;
    out.prev_clip = frame.prev_view_proj * vec4f(previous_world, 1.0);
    return out;
}

@vertex
fn vs_particles_distortion(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleVsOut {
    return vs_particles_impl(in, ii, true);
}

// UV кадра flipbook-атласа: level 0 + полтекселя inset, чтобы соседние
// кадры не смешивались на границе.
fn particle_uv(uv: vec2f, frame_index: f32, tiles: vec2f, layer: i32) -> vec2f {
    let frame_count = tiles.x * tiles.y;
    let f = clamp(floor(frame_index), 0.0, frame_count - 1.0);
    let col = f - tiles.x * floor(f / tiles.x);
    let row = floor(f / tiles.x);
    let cell = vec2f(col, row);
    let lo = cell / tiles;
    let hi = (cell + vec2f(1.0)) / tiles;
    // Level 0 + полтекселя: соседние кадры не смешиваются на границе atlas.
    let inset = 0.5 / vec2f(sg_material_dimensions(material_tex, layer, 0u));
    return clamp((cell + uv) / tiles, lo + inset, hi - inset);
}

// Flow-UV (этап 6): фаза центрируется, каждая фаза удерживается в текущей
// ячейке атласа particle_uv. phase — абсолютная фаза (fract внутри).
fn particle_flow_uv(
    uv: vec2f,
    flow: vec2f,
    phase: f32,
    strength: f32,
    frame_index: f32,
    tiles: vec2f,
    layer: i32,
) -> vec2f {
    return particle_uv(uv - flow * (fract(phase) - 0.5) * strength, frame_index, tiles, layer);
}

// Тангенсная нормаль частицы → мир: TBN из вершинных tangent/bitangent/normal
// (они уже лежат в мировом пространстве после vs_particles_impl).
fn particle_world_normal(vs: ParticleVsOut, tangent_normal: vec3f) -> vec3f {
    let tbn = mat3x3f(
        normalize(vs.tangent),
        normalize(vs.bitangent),
        normalize(vs.normal),
    );
    return normalize(tbn * tangent_normal);
}

// Прежний sun+hemi частицы (без PBR/точечных).
fn particle_lighting(n: vec3f) -> vec3f {
    let sun = max(dot(n, normalize(frame.sun_dir.xyz)), 0.0);
    let hemi = n.y * 0.5 + 0.5;
    let ambient = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, hemi);
    return ambient + frame.sun_color.rgb * frame.sun_dir.w * sun;
}

// Неподключённый lighting следует ИТОГОВОЙ normal: пользовательская нормаль
// включает sun+hemi даже без inline normal-layer, а нейтраль без карты —
// прежний unlit. Явно подключённый lighting заменяет этот дефолт.
fn particle_default_lighting(
    vs: ParticleVsOut,
    tangent_normal: vec3f,
    normal_layer: i32,
) -> vec3f {
    let custom_normal = any(abs(tangent_normal - vec3f(0.0, 0.0, 1.0)) > vec3f(1e-5));
    return select(
        vec3f(1.0),
        particle_lighting(particle_world_normal(vs, tangent_normal)),
        normal_layer > 0 || custom_normal,
    );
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

// Общий эпилог color- и distortion-энтри (этап 6): flipbook/flow, albedo,
// normal-карта, свет и хост-значения портов Particle Output. Одна пара
// маркеров SG на весь шаблон.
struct ParticleShade {
    // SG color/alpha (замена хостового результата).
    color: vec4f,
    lighting: vec3f,
    // Смещение экранного UV (уже с strength/aspect) для distortion-пасса.
    distortion: vec2f,
    // Множитель покрытия графа (дефолт 1).
    coverage: f32,
    screen_uv: vec2f,
};

fn particle_shade(in: ParticleVsOut) -> ParticleShade {
    let system = systems[in.system];
    let flow_layer = i32(system.flags.w + 0.5);
    let flow_enabled = flow_layer > 0 && system.flags.z > 0.0;
    let color_layer = i32(system.layers.x + 0.5);
    var uv0 = particle_uv(in.uv, in.flipbook_frame, system.anim.xy, color_layer);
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
        // Центрированные фазы + треугольный crossfade скрывают сброс потока;
        // particle_uv удерживает обе фазы внутри текущей ячейки атласа.
        uv0 = particle_flow_uv(
            in.uv,
            flow,
            in.lifetime_t,
            system.flags.z,
            in.flipbook_frame,
            system.anim.xy,
            color_layer,
        );
        uv1 = particle_flow_uv(
            in.uv,
            flow,
            in.lifetime_t + 0.5,
            system.flags.z,
            in.flipbook_frame,
            system.anim.xy,
            color_layer,
        );
        flow_blend = abs(fract(in.lifetime_t) * 2.0 - 1.0);
    }
    var color = textureSampleLevel(
        material_tex,
        material_sampler,
        uv0,
        color_layer,
        0.0,
    );
    if (flow_enabled) {
        let color1 = textureSampleLevel(
            material_tex,
            material_sampler,
            uv1,
            color_layer,
            0.0,
        );
        color = mix(color, color1, flow_blend);
    }
    // Hashed alpha: микродеталь маски вблизи усредняется mip-floor'ом,
    // RGB остаётся резким. Ветка одинакова для всей системы, а все
    // производные и выборки выполняются до discard.
    if (system.hashing.x > 0.5 && color_layer > 0) {
        let texel = vec2f(sg_material_dimensions(material_tex, color_layer, 0u));
        var cut_alpha = textureSampleLevel(
            material_tex,
            material_sampler,
            uv0,
            color_layer,
            alpha_cut_lod(uv0, texel),
        ).a;
        if (flow_enabled) {
            let cut_alpha1 = textureSampleLevel(
                material_tex,
                material_sampler,
                uv1,
                color_layer,
                alpha_cut_lod(uv1, texel),
            ).a;
            cut_alpha = mix(cut_alpha, cut_alpha1, flow_blend);
        }
        color.a = cut_alpha;
    }
    color *= in.color;

    let normal_layer = i32(system.layers.w + 0.5);
    var normal_tangent = vec3f(0.0, 0.0, 1.0);
    if (normal_layer > 0) {
        var map_n = sg_material_normal(material_data_tex, normal_layer, textureSampleLevel(
            material_data_tex,
            material_sampler,
            uv0,
            normal_layer,
            0.0,
        ).rgb);
        if (flow_enabled) {
            let map_n1 = sg_material_normal(material_data_tex, normal_layer, textureSampleLevel(
                material_data_tex,
                material_sampler,
                uv1,
                normal_layer,
                0.0,
            ).rgb);
            map_n = mix(map_n, map_n1, flow_blend);
        }
        normal_tangent = graphon_tangent_unit(vec3f(map_n.xy * system.flags.y, map_n.z));
    }
    // Хост-дефолт normal; lighting/distortion ниже вычисляются уже из
    // sg_particle_normal, поэтому подключённая нормаль управляет обоими.
    let particle_host_normal = normal_tangent;
    let aspect = vec2f(frame.viewport.y / frame.viewport.x, 1.0);
    //%SG_BEGIN%
    let sg_particle_color = color.rgb;
    let sg_particle_alpha = color.a;
    let sg_particle_normal = particle_host_normal;
    let sg_particle_lighting = particle_default_lighting(in, sg_particle_normal, normal_layer);
    let sg_particle_distortion = sg_particle_normal.xy * system.anim.z * aspect;
    let sg_particle_coverage = 1.0;
    //%SG_END%

    var shade: ParticleShade;
    shade.color = vec4f(sg_particle_color, sg_particle_alpha);
    shade.lighting = sg_particle_lighting;
    shade.distortion = sg_particle_distortion;
    shade.coverage = sg_particle_coverage;
    shade.screen_uv = in.pos.xy * frame.viewport.zw;
    return shade;
}

fn particle_fragment_color(in: ParticleVsOut, cutout: bool) -> vec4f {
    let system = systems[in.system];
    let shade = particle_shade(in);
    // Порт lighting умножен и встроенным дефолтом (1 — unlit), и светом графа.
    let color = vec4f(shade.color.rgb * shade.lighting, shade.color.a);
    let alpha = soft_coverage(in.pos, color.a, system.layers.y) * shade.coverage;
    if (system.hashing.x > 0.5) {
        if (!frame_hashed_alpha_keep(alpha, in.world)) {
            discard;
        }
        // Вероятность выживания уже несёт исходную альфу: повторное
        // premultiply на неё дало бы двойное ослабление покрытия.
        return vec4f(color.rgb, 1.0);
    }
    if (cutout && alpha < system.variants.w) {
        discard;
    }
    // Additive (mode 1): тот же premultiplied rgb, но dst не аттенуируется.
    let out_alpha = select(alpha, 0.0, system.layers.z > 0.5);
    return vec4f(color.rgb * alpha, out_alpha);
}

@fragment
fn fs_particles(in: ParticleVsOut) -> @location(0) vec4f {
    return particle_fragment_color(in, false);
}

@fragment
fn fs_particles_depth(in: ParticleVsOut) -> @location(0) vec4f {
    return particle_fragment_color(in, true);
}

/// Поздний depth-only проход в depth_merged: после particles, поэтому стекло
/// уже записано и не затирается копией rt.depth. Тот же graph alpha/cutoff.
@fragment
fn fs_particles_depth_only(in: ParticleVsOut) {
    let _color = particle_fragment_color(in, true);
}

struct ParticleMotionOut {
    @location(0) color: vec4f,
    @location(1) velocity: vec2f,
};

fn particle_velocity(in: ParticleVsOut) -> vec2f {
    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.prev_clip.xy / in.prev_clip.w;
    return ndc_now - ndc_prev;
}

fn particle_motion_out(in: ParticleVsOut, cutout: bool) -> ParticleMotionOut {
    var out: ParticleMotionOut;
    out.color = particle_fragment_color(in, cutout);
    out.velocity = particle_velocity(in);
    return out;
}

@fragment
fn fs_particles_motion(in: ParticleVsOut) -> ParticleMotionOut {
    return particle_motion_out(in, false);
}

@fragment
fn fs_particles_depth_motion(in: ParticleVsOut) -> ParticleMotionOut {
    return particle_motion_out(in, true);
}

struct ParticleHashedMotionOut {
    @location(0) color: vec4f,
    @location(1) velocity: vec2f,
    @location(2) mask: vec4u,
};

// Hashed Alpha всегда использует depth+motion pipeline. Бит 30 попадает и в
// текущую маску, и в её TAA-снимок; строгая валидация истории релаксится на
// обеих сторонах стохастического силуэта.
@fragment
fn fs_particles_hashed_motion(in: ParticleVsOut) -> ParticleHashedMotionOut {
    var out: ParticleHashedMotionOut;
    out.color = particle_fragment_color(in, true);
    out.velocity = particle_velocity(in);
    // Выживший бинарный фрагмент — новый передний surface: его mask заменяет
    // ID/post/forward-биты фона. Отброшенные фрагменты сохраняют фон через
    // LoadOp::Load, а не-хэш pipelines имеют mask write mask NONE.
    out.mask = vec4u(MASK_BIT_ALPHA_HASH);
    return out;
}

@fragment
fn fs_particles_distortion(in: ParticleVsOut) -> @location(0) vec4f {
    let system = systems[in.system];
    let shade = particle_shade(in);
    let mask_layer = i32(system.anim.w + 0.5);
    let mask = textureSampleLevel(material_data_tex, material_sampler, in.uv, mask_layer, 0.0).r;
    // Alpha-порт сюда не входит: built-in distortion coverage = particle
    // color alpha × mask; coverage-порт — явный множитель графа (дефолт 1).
    let coverage = soft_coverage(in.pos, in.color.a * mask, system.layers.y) * shade.coverage;
    let sample_uv = clamp(shade.screen_uv + shade.distortion, vec2f(0.0), vec2f(1.0));
    let distorted = textureSampleLevel(scene_color, material_sampler, sample_uv, 0.0).rgb;
    // Rain ribbons share this premultiplied post-fog pass so a dense cloud
    // layer cannot replace precipitation on pixels without opaque depth.
    if (in.rain != 0u) {
        let d = textureLoad(g_depth, vec2i(in.pos.xy), 0);
        let fade = clamp((linear_depth(d) - linear_depth(in.pos.z)) / max(system.layers.y, 0.001), 0.0, 1.0);
        let edge = (in.uv - vec2f(0.5)) * 2.0;
        let shape = max(0.0, 1.0 - edge.y * edge.y) * (1.0 - smoothstep(0.3, 1.0, abs(edge.x)));
        let alpha = in.color.a * shape * fade;
        return vec4f(in.color.rgb * alpha, alpha);
    }
    return vec4f(distorted * coverage, coverage);
}
