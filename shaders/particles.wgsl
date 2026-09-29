// Частицы (этап 17): CPU-симуляция в мире, GPU рисует билборды из
// storage-буфера записей (draw(0..6, first..first+count) — instance_index
// глобальный по буферу). Пасс идёт после gi_apply и ДО volumetric_fog:
// пишем в gi_applied с Load — частицы попадают в туман и в scene_color
// (преломления стекла), но не в SSR-отражения этого кадра (известное
// ограничение, как у стекла — без velocity).
//
// Задел под GPU-путь (17g): записи уже в storage-буфере — compute-симуляция
// позже заменит ПИСАТЕЛЯ буфера, этот пасс не меняется.

#import "common.wgsl"

@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;

// Записи частиц (48 Б, зеркало graphon_render::snapshot::ParticleRecord).
@group(1) @binding(0) var<storage, read> particles: array<Particle>;
// Параметры системы кадра: x = слой текстуры, y = глубина fade мягких
// частиц (0 — выкл), z = флаг additive (rgb домножается на альфу —
// аддитивный блендинг читает только rgb). Слоты по 256 Б, динамический
// offset = номер системы.
@group(1) @binding(1) var<uniform> system: vec4f;
@group(1) @binding(2) var g_depth: texture_depth_2d;

struct Particle {
    pos_size: vec4f, // xyz позиция (мир), w размер
    color: vec4f,    // rgba линейный
    misc: vec4f,     // x угол (рад), y растяжка, zw скорость (view-space xy)
}

struct VsIn {
    @location(0) corner: vec2f, // квадрат ±0.5
};

struct ParticleVsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) world: vec3f,
};

@vertex
fn vs_particles(in: VsIn, @builtin(instance_index) ii: u32) -> ParticleVsOut {
    let p = particles[ii];
    // Поворот квада в плоскости экрана.
    var c = in.corner;
    let srot = sin(p.misc.x);
    let crot = cos(p.misc.x);
    c = vec2f(c.x * crot - c.y * srot, c.x * srot + c.y * crot);

    // Билборд: оси экрана из колонок inv_view (right = колонка 0,
    // up = колонка 1). Растяжка — вдоль мировой скорости, длина растёт
    // со скоростью (view-space xy из записи).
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

    var out: ParticleVsOut;
    out.pos = frame.view_proj * vec4f(world, 1.0);
    out.uv = in.corner + vec2f(0.5);
    out.color = p.color;
    out.world = world;
    return out;
}

@fragment
fn fs_particles(in: ParticleVsOut) -> @location(0) vec4f {
    let layer = i32(system.x + 0.5);
    var color = textureSample(material_tex, material_sampler, in.uv, layer);
    color *= in.color;

    // Мягкие частицы: fade по линейной глубине — сцена позади фрагмента
    // даёт (scene − frag) ≥ 0, у пересечения с геометрией альфа гаснет.
    var alpha = color.a;
    let soft = system.y;
    if (soft > 0.0) {
        let uv = in.pos.xy / in.pos.w * vec2f(0.5, -0.5) + vec2f(0.5);
        if (all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0))) {
            let d = textureLoad(g_depth, vec2i(uv * vec2f(textureDimensions(g_depth))), 0);
            if (d < 1.0) {
                let frag_lin = linear_depth(in.pos.z / in.pos.w);
                let scene_lin = linear_depth(d);
                alpha *= clamp((scene_lin - frag_lin) / soft, 0.0, 1.0);
            }
        }
    }
    // Аддитивный блендинг читает только rgb: яркость гасится альфой
    // (текстурной и мягким fade) прямо в цвете.
    if (system.z > 0.5) {
        color = vec4f(color.rgb * alpha, alpha);
    }
    return vec4f(color.rgb, alpha);
}
