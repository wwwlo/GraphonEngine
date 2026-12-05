// Пример архитектуры рукописного surface-шейдера (SG16): трипланар.
// Демонстрирует ФРАГМЕНТНУЮ часть — текстурирование по мировым осям без UV-
// развёртки (классика для террейна/кирпича), веса по |нормали|, процедурную
// сетку-фолбэк для «пустого» слоя 0. Вершинная часть — минимальный каркас
// из стартера (см. shaders/starter_surface.wgsl).
//
// Назначение: драг на объект или GRAPHON_SHADER_GRAPH=<этот файл>.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

const BLEND_SHARPNESS = 4.0;
const UV_SCALE = 0.5;
const GRID_DENSITY = 8.0;
const GRID_WIDTH = 0.06;

// ── Свои функции: трипланар — сэмпл по трём проекциям мировой точки ───────

// Сетка на плоскости: линии по решётке UV (для слоя 0 — вместо белого).
fn grid_factor(uv: vec2f) -> f32 {
    let f = abs(fract(uv * GRID_DENSITY) - vec2f(0.5));
    let line = min(f.x, f.y) < GRID_WIDTH;
    return select(1.0, 0.55, line);
}

// Трипланар-сэмпл: x-проекция читает (z,y), y — (x,z), z — (x,y).
// Все три textureSample — безусловно (divergent flow запрещён), вес — 0.
fn triplanar(world_pos: vec3f, n: vec3f, layer: i32) -> vec3f {
    let w = pow(abs(n), vec3f(BLEND_SHARPNESS));
    let total = w.x + w.y + w.z;
    let tx = textureSample(material_tex, material_sampler, fract(vec2f(world_pos.z, world_pos.y) * UV_SCALE), layer).rgb;
    let ty = textureSample(material_tex, material_sampler, fract(vec2f(world_pos.x, world_pos.z) * UV_SCALE), layer).rgb;
    let tz = textureSample(material_tex, material_sampler, fract(vec2f(world_pos.x, world_pos.y) * UV_SCALE), layer).rgb;
    let gx = grid_factor(vec2f(world_pos.z, world_pos.y));
    let gy = grid_factor(vec2f(world_pos.x, world_pos.z));
    let gz = grid_factor(vec2f(world_pos.x, world_pos.y));
    let tex = (tx * w.x + ty * w.y + tz * w.z) / total;
    let grid = (gx * w.x + gy * w.y + gz * w.z) / total;
    return tex * grid;
}

// ── Вершинная часть: каркас как в стартере (см. starter_surface.wgsl) ─────

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
};

struct VsOutGBuffer {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32,
    @location(5) uv: vec2f,
};

fn vertex_forward(in: VsIn, ii: u32) -> VsOutGBuffer {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: VsOutGBuffer;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.clip_now = out.pos;
    out.clip_prev = frame.prev_view_proj * object.prev_model * vec4f(in.pos, 1.0);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    return vertex_forward(in, ii);
}

@vertex
fn vs_mesh_skinned(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutGBuffer {
    return vertex_forward(in, ii);
}

// ── Фрагментная часть ─────────────────────────────────────────────────────

struct GBufferOut {
    @location(0) light: vec4f,
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) gbuffer2: vec4f,
    @location(4) velocity: vec4f,
    @location(6) sss_profile: vec4u,
    @location(5) mask: vec4u,
};

@fragment
fn fs_gbuffer(in: VsOutGBuffer) -> GBufferOut {
    let object = instances[in.obj];
    let n = normalize(in.normal);
    let layer = i32(object.info.w + 0.5);

    // Слой 0 («текстуры нет») — сетка показывает оси трипланара;
    // назначенный слой — честный трипланар по текстуре материала.
    var albedo = object.albedo.rgb * triplanar(in.world, n, layer);

    // Шероховатость — по доминирующей оси: грани «более плоские» глаже.
    let flatness = pow(max(abs(n.y), max(abs(n.x), abs(n.z))), 2.0);
    let roughness = mix(0.65, 0.35, flatness);

    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.clip_prev.xy / in.clip_prev.w;

    var out: GBufferOut;
    out.light = vec4f(albedo * object.params.z, 1.0);
    out.gbuffer0 = vec4f(albedo, 1.0);
    out.gbuffer1 = vec4f(oct_encode((frame.view * vec4f(n, 0.0)).xyz), roughness, 1.0);
    out.gbuffer2 = vec4f(clamp(object.params.y, 0.0, 1.0), 0.04, 0.0, 1.0);
    out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);
    out.mask = vec4u(0u);
    out.sss_profile = vec4u(0u);
    return out;
}
