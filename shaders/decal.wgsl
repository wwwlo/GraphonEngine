// Deferred-декаль: объём проецируется вдоль локальной Y (пятно на земле).
// Пишет только GBuffer0 (albedo) с alpha-blend; нормали/roughness не трогает.
// Раскладка GBuffer — docs/RENDER_PIPELINE.md §5.

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,
    misc: vec4f,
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

struct Decal {
    model: mat4x4f,
    inv_model: mat4x4f,
    color_alpha: vec4f, // rgb цвет, a пиковая непрозрачность
    params: vec4f,      // x = roughness override, yzw — резерв
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var<uniform> decal: Decal;

struct GBufferOut {
    // light_buffer/velocity не пишутся (write_mask empty), MRT 6-таргетная.
    // gbuffer1: мокрые нормали (к 0.5,0.5) + roughness — blend по альфе.
    // mask: R32U бит 0 — «аномальная поверхность» (Unigine: юзерские биты).
    @location(0) unused0: vec4f,
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) unused3: vec4f,
    @location(4) unused4: vec4f,
    @location(5) mask: vec4u,
}

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
};

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
};

@vertex
fn vs_decal(in: VsIn) -> VsOut {
    let world = decal.model * vec4f(in.pos, 1.0);
    var out: VsOut;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    return out;
}

@fragment
fn fs_decal(in: VsOut) -> GBufferOut {
    // Локальные координаты в объёме декали: бокс [-0.5, 0.5].
    let local = (decal.inv_model * vec4f(in.world, 1.0)).xyz;

    // Радиальное затухание в плоскости XZ (пятно). По Y не затухаем:
    // все рисуемые фрагменты лежат на гранях бокса (|local.y| = 0.5),
    // протяжённость и так ограничена геометрией.
    let r = length(local.xz) * 2.0;
    let alpha = decal.color_alpha.a * clamp(1.0 - r, 0.0, 1.0);
    // Хвост пятна не рисуем: не засоряем Material Mask и экономим блендинг.
    if (alpha < 0.04) {
        discard;
    }

    var out: GBufferOut;
    out.gbuffer0 = vec4f(decal.color_alpha.rgb, alpha);
    // Мокрые нормали: тянем к view-вертикали (0.5,0.5 = octa от (0,0,1)).
    out.gbuffer1 = vec4f(0.5, 0.5, clamp(decal.params.x, 0.045, 1.0), alpha);
    out.mask = vec4u(1u);
    return out;
}

