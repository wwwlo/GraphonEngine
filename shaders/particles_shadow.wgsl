// Частицы в тенях: alpha-only depth-проход cast_shadows-систем.
//
// Встроенное тело (без графа) — albedo × particle color с теми же
// flipbook/flow-фазами, что у color-прохода; шейдер-граф редуцируется
// кодогеном (shader_graph::shadow_fragment_source) до порта «Альфа» выхода
// «Частица (выход)» (sg_particle_alpha). Soft-depth, coverage и lighting в
// тени не применяются: единственный выход — глубина.
//
// CSM: pos = cascade_vp × world (ортогональная матрица каскада). Грани
// точечных: VS сохраняет настоящий clip position, а point FS вычисляет
// линейную дистанцию/радиус через @frag_depth.
//
// Группа 0 — bgl_shadow_sg_vp: b1 cascade_vp, b2 sel (позиция огня + 1/радиус
// для граней), b4 материальный массив, b6 сэмплер, b9 data-массив карт.
// Группа 1 — bgl_particles: записи частиц и параметры систем, b2 —
// g_depth основной камеры; страницу
// sg_params (b4) добавляет кодоген графам с параметрами.

#import "common.wgsl"

@group(0) @binding(1) var<uniform> cascade_vp: mat4x4f;
@group(0) @binding(2) var<uniform> sel: array<vec4<u32>, 2u>;
@group(0) @binding(4) var material_tex: texture_2d_array<f32>;
@group(0) @binding(6) var material_sampler: sampler;
@group(0) @binding(9) var material_data_tex: texture_2d_array<f32>;

fn shadow_camera_uv(camera_pos: vec4f) -> vec2f {
    return camera_pos.xy / camera_pos.w * vec2f(0.5, -0.5) + vec2f(0.5);
}

fn shadow_depth_fade(camera_pos: vec4f, distance: f32) -> f32 {
    let uv = shadow_camera_uv(camera_pos);
    if (camera_pos.w <= 1e-6
        || any(uv < vec2f(0.0))
        || any(uv >= vec2f(1.0)))
    {
        return 1.0;
    }
    let dims = textureDimensions(g_depth);
    let pix = min(vec2i(uv * vec2f(dims)), vec2i(dims) - vec2i(1));
    let scene_depth = textureLoad(g_depth, pix, 0);
    let frag_depth = camera_pos.z / camera_pos.w;
    return smoothstep(
        0.0,
        max(distance, 1e-5),
        linear_depth(scene_depth) - linear_depth(frag_depth),
    );
}

@group(1) @binding(0) var<storage, read> particles: array<Particle>;
@group(1) @binding(1) var<storage, read> systems: array<ParticleSystem>;
@group(1) @binding(2) var g_depth: texture_depth_2d;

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

struct ParticleShadowVsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) tangent: vec3f,
    @location(3) bitangent: vec3f,
    @location(4) normal: vec3f,
    @location(5) @interpolate(flat) system: u32,
    @location(6) @interpolate(flat) flipbook_frame: f32,
    @location(7) @interpolate(flat) lifetime_t: f32,
    @location(8) world: vec3f,
    @location(9) camera_pos: vec4f,
};

// Дегенеративный квад: все вершины в одной точке вне clip-объёма (z=2) —
// невидимая частица, Distortion и cast_shadows=false не растеризуются.
fn particle_shadow_degenerate() -> ParticleShadowVsOut {
    var out: ParticleShadowVsOut;
    out.pos = vec4f(0.0, 0.0, 2.0, 1.0);
    out.uv = vec2f(0.0);
    out.color = vec4f(0.0);
    out.tangent = vec3f(1.0, 0.0, 0.0);
    out.bitangent = vec3f(0.0, 1.0, 0.0);
    out.normal = vec3f(0.0, 0.0, 1.0);
    out.system = 0u;
    out.flipbook_frame = 0.0;
    out.lifetime_t = 0.0;
    out.world = vec3f(0.0);
    out.camera_pos = out.pos;
    return out;
}

// Индекс системы для кастера; -1 — растеризовать квад не нужно.
fn particle_shadow_system(index: u32) -> i32 {
    if (index >= arrayLength(&systems)) {
        return -1;
    }
    let system = systems[index];
    if (system.flags.x < 0.5 || system.layers.z > 1.5 || system.variants.y < 0.5) {
        return -1;
    }
    return i32(index);
}

struct ParticleBillboard {
    world: vec3f,
    tangent: vec3f,
    bitangent: vec3f,
    normal: vec3f,
};

// Camera-facing билборд particles.wgsl: точка центра, поворот в плоскости
// экрана, растяжка по view-space скорости. Базис — камера кадра (тень
// отбрасывает тот же силуэт квада, что видит основной вид).
fn particle_shadow_billboard(p: Particle, corner: vec2f) -> ParticleBillboard {
    var c = corner;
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
    var out: ParticleBillboard;
    out.world = world;
    out.tangent = tangent;
    // V растёт вниз: bitangent смотрит вниз для +Y normal-карты.
    out.bitangent = -normalize(cross(normal, tangent));
    out.normal = normal;
    return out;
}

// Позиция грани точечного источника: настоящий clip position; линейную
// глубину после интерполяции world запишет fs_particles_point_shadow.
fn particle_point_shadow_pos(world: vec3f) -> vec4f {
    return cascade_vp * vec4f(world, 1.0);
}

@vertex
fn vs_particles_shadow(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleShadowVsOut {
    var out = particle_shadow_degenerate();
    let p = particles[ii];
    let system_index = particle_shadow_system(u32(p.anim.y + 0.5));
    if (system_index < 0) {
        return out;
    }
    let billboard = particle_shadow_billboard(p, in.corner);
    out.pos = cascade_vp * vec4f(billboard.world, 1.0);
    out.world = billboard.world;
    out.camera_pos = frame.view_proj * vec4f(billboard.world, 1.0);
    out.uv = vec2f(in.corner.x + 0.5, 0.5 - in.corner.y);
    out.color = p.color;
    out.tangent = billboard.tangent;
    out.bitangent = billboard.bitangent;
    out.normal = billboard.normal;
    out.system = u32(system_index);
    out.flipbook_frame = p.anim.x;
    out.lifetime_t = p.anim.z;
    return out;
}

@vertex
fn vs_particles_point_shadow(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleShadowVsOut {
    var out = particle_shadow_degenerate();
    let p = particles[ii];
    let system_index = particle_shadow_system(u32(p.anim.y + 0.5));
    if (system_index < 0) {
        return out;
    }
    let billboard = particle_shadow_billboard(p, in.corner);
    out.pos = particle_point_shadow_pos(billboard.world);
    out.world = billboard.world;
    out.camera_pos = frame.view_proj * vec4f(billboard.world, 1.0);
    out.uv = vec2f(in.corner.x + 0.5, 0.5 - in.corner.y);
    out.color = p.color;
    out.tangent = billboard.tangent;
    out.bitangent = billboard.bitangent;
    out.normal = billboard.normal;
    out.system = u32(system_index);
    out.flipbook_frame = p.anim.x;
    out.lifetime_t = p.anim.z;
    return out;
}

// UV кадра flipbook-атласа (паритет particles.wgsl): level 0 + полтекселя
// inset, чтобы соседние кадры не смешивались на границе.
fn particle_uv(uv: vec2f, frame_index: f32, tiles: vec2f, layer: i32) -> vec2f {
    let frame_count = tiles.x * tiles.y;
    let f = clamp(floor(frame_index), 0.0, frame_count - 1.0);
    let col = f - tiles.x * floor(f / tiles.x);
    let row = floor(f / tiles.x);
    let cell = vec2f(col, row);
    let lo = cell / tiles;
    let hi = (cell + vec2f(1.0)) / tiles;
    let inset = 0.5 / vec2f(sg_material_dimensions(material_tex, layer, 0u));
    return clamp((cell + uv) / tiles, lo + inset, hi - inset);
}

// Flow-UV (паритет particles.wgsl): фаза центрируется, каждая фаза
// удерживается в текущей ячейке атласа.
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

// Тангенсная нормаль частицы → мир по TBN вершин (нужен графам, читающим
// «Нормаль частицы» в поддереве альфы).
fn particle_world_normal(vs: ParticleShadowVsOut, tangent_normal: vec3f) -> vec3f {
    let tbn = mat3x3f(
        normalize(vs.tangent),
        normalize(vs.bitangent),
        normalize(vs.normal),
    );
    return normalize(tbn * tangent_normal);
}

// Альфа тени: albedo × particle color с теми же flipbook/flow-фазами, что у
// color-прохода. Маркеры заменяются кодогеном на редукцию графа до порта
// «Альфа»; дефолтное тело — бит-в-бит текстура альфы без графа.
fn particle_shadow_alpha(in: ParticleShadowVsOut) -> f32 {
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
    // Паритет mip-floor с color-проходом: сглаживается только альфа среза.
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
    //%SG_BEGIN%
    let sg_particle_alpha = color.a;
    //%SG_END%
    return sg_particle_alpha;
}

fn particle_shadow_cutout(in: ParticleShadowVsOut) {
    let system = systems[in.system];
    // Срез альфы системы (variants.w): порог материала, как у
    // depth-энтри particles.wgsl, но без soft-depth и coverage.
    let alpha = particle_shadow_alpha(in);
    if (system.hashing.x > 0.5) {
        if (!frame_hashed_alpha_keep(alpha, in.world)) {
            discard;
        }
    } else if (alpha < system.variants.w) {
        discard;
    }
}

@fragment
fn fs_particles_shadow(in: ParticleShadowVsOut) {
    particle_shadow_cutout(in);
}

@fragment
fn fs_particles_point_shadow(in: ParticleShadowVsOut) -> @builtin(frag_depth) f32 {
    particle_shadow_cutout(in);
    let light_pos = vec3f(
        bitcast<f32>(sel[0].x),
        bitcast<f32>(sel[0].y),
        bitcast<f32>(sel[0].z),
    );
    let inv_range = bitcast<f32>(sel[0].w);
    return length(in.world - light_pos) * inv_range;
}
