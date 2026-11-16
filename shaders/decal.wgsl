// Deferred-декаль (50a): бокс проецируется вдоль локальной Y (нормали
// поверхности спавна), UV — локальные XZ бокса. Читает копии GBuffer0/1/2
// и лерпит каналы сам по флагам Decal.layers.w — у пайплайна blend
// выключен, поэтому «флаг сброшен» = честное «канал не трогаем».
// Текстуры берутся из пулов кадра (группа 0): material_tex — альбедо
// (sRGB-семплинг), material_data_tex — линейные normal/MR. Слой 0 = «нет».
// Раскладка GBuffer — docs/RENDER_PIPELINE.md §5.

#import "common.wgsl"

struct Decal {
    model: mat4x4f,
    inv_model: mat4x4f,
    color_alpha: vec4f, // rgb tint, a пиковая непрозрачность
    params: vec4f,      // x = roughness, y = metal, zw — резерв
    layers: vec4u,      // x альбедо, y normal, z MR, w флаги decal_blend
}

const F_ALBEDO: u32 = 1u;
const F_NORMAL: u32 = 2u;
const F_ROUGH: u32 = 4u;
const F_METAL: u32 = 8u;

@group(1) @binding(0) var<storage, read> decals: array<Decal>;
@group(1) @binding(1) var g0_copy: texture_2d<f32>;
@group(1) @binding(2) var g1_copy: texture_2d<f32>;
@group(1) @binding(3) var g2_copy: texture_2d<f32>;

// Пулы текстур кадра — те же биндинги, что у mesh.wgsl (bgl_frame).
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

struct GBufferOut {
    // light_buffer/velocity не пишутся (write_mask empty), MRT 6-таргетная.
    // gbuffer0: альбедо — lerp(orig, текстура×tint / tint) по маске; в
    // режимах RG16/RGB10A2 канал a — шероховатость (у GBuffer1 нет своего).
    // gbuffer1: нормали (кодировка по режиму frame.normals.x) + roughness
    // (только режим RGBA8 — канал b) — лерп по флагам.
    // gbuffer2: металличность (R) — лерп по флагу, остальное из копии.
    // mask: R32U бит 0 — «аномальная поверхность» (Unigine: юзерские биты).
    @location(0) unused0: vec4f,
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) gbuffer2: vec4f,
    @location(4) unused4: vec4f,
    @location(5) mask: vec4u,
}

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
};

struct VsOutDecal {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) @interpolate(flat) index: u32,
};

@vertex
fn vs_decal(in: VsIn, @builtin(instance_index) ii: u32) -> VsOutDecal {
    let decal = decals[ii];
    let world = decal.model * vec4f(in.pos, 1.0);
    var out: VsOutDecal;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.index = ii;
    return out;
}

@fragment
fn fs_decal(in: VsOutDecal) -> GBufferOut {
    let decal = decals[in.index];
    let flags = decal.layers.w;

    // Локальные координаты в объёме декали: бокс [-0.5, 0.5], Y — нормаль
    // поверхности. UV пятна — XZ-плоскость бокса.
    let local = (decal.inv_model * vec4f(in.world, 1.0)).xyz;
    let uv = local.xz + 0.5;

    // Пиксель прежнего GBuffer (копия снята до пасса).
    let pix = vec2i(in.pos.xy);
    let orig0 = textureLoad(g0_copy, pix, 0);
    let orig1 = textureLoad(g1_copy, pix, 0);
    let orig2 = textureLoad(g2_copy, pix, 0);

    // Маска: с альбедо-текстурой — её альфа; без — радиальный фейд в XZ
    // (прежнее «пятно», r=0 центр, r=1 кромка).
    let albedo_layer = i32(decal.layers.x);
    let has_tex = albedo_layer > 0;
    let radial = clamp(1.0 - length(local.xz) * 2.0, 0.0, 1.0);
    var tex = vec4f(1.0);
    if (has_tex) {
        tex = textureSample(material_tex, material_sampler, uv, albedo_layer);
    }
    let mask = decal.color_alpha.a * select(radial, tex.a, has_tex);
    // Хвост пятна не рисуем: не засоряем Material Mask и экономим блендинг.
    if (mask < 0.04) {
        discard;
    }

    // Альбедо (GBuffer0.rgb): текстура×tint либо tint; флаг сброшен — orig.
    let stain_rgb = select(decal.color_alpha.rgb, tex.rgb * decal.color_alpha.rgb, has_tex);
    let albedo = select(orig0.rgb, stain_rgb, (flags & F_ALBEDO) != 0u);

    // MR-карта одним сэмплом: G — множитель шероховатости, B — металл
    // (раскладка glTF, как у мешей 44b).
    var mr = vec4f(1.0, 1.0, 0.0, 1.0);
    let mr_layer = i32(decal.layers.z);
    if (mr_layer > 0) {
        mr = textureSample(material_data_tex, material_sampler, uv, mr_layer);
    }

    // Нормаль (GBuffer1, кодировка по режиму frame.normals.x): normal-карта
    // в базисе бокса (X/Z оси модели, Y — нормаль) либо «мокрое пятно» к
    // view-вертикали; флаг сброшен — прежнее значение проходит как есть
    // (кодировка-агностично: копия в той же кодировке). Упаковка замены —
    // pack_gbuffer1 (дизер ±½LSB, общий с mesh.wgsl), z/a сохраняем.
    var n_out = orig1;
    if ((flags & F_NORMAL) != 0u) {
        let n_layer = i32(decal.layers.y);
        var n_world = decal.model[1].xyz;
        if (n_layer > 0) {
            let map_n = textureSample(material_data_tex, material_sampler, uv, n_layer).rgb * 2.0 - 1.0;
            let tbn = mat3x3f(
                normalize(decal.model[0].xyz),
                normalize(decal.model[1].xyz),
                normalize(decal.model[2].xyz),
            );
            n_world = tbn * map_n;
        }
        let n_view = normalize((frame.view * vec4f(normalize(n_world), 0.0)).xyz);
        let packed = pack_gbuffer1(n_view, 0.0, in.pos.xy);
        n_out = select(vec4f(packed.xy, orig1.z, orig1.a), vec4f(packed.rgb, orig1.a),
                       frame.normals.x > 1.5);
    }

    // Шероховатость: scalar × G-канал MR-карты; флаг сброшен — orig. Канал
    // источника/записи зависит от режима: RGBA8 — gbuffer1.b, режимы
    // RG16/RGB10A2 — gbuffer0.a (у GBuffer1 нет канала под rough).
    let rough = decal.params.x * mr.g;
    let rough_src = select(orig1.z, orig0.a, frame.normals.x > 0.5);
    let rough_out = select(rough_src, clamp(rough, 0.045, 1.0), (flags & F_ROUGH) != 0u);

    // Металличность (gbuffer2.r): B-канал MR-карты либо scalar; флаг сброшен — orig.
    let metal = select(decal.params.y, mr.b, mr_layer > 0);
    let metal_out = select(orig2.r, clamp(metal, 0.0, 1.0), (flags & F_METAL) != 0u);

    var out: GBufferOut;
    // g0.a: режим 0 — прежнее (зарезервирован под запечённый AO), режимы
    // 1/2 — итоговая шероховатость.
    out.gbuffer0 = vec4f(albedo, select(orig0.a, rough_out, frame.normals.x > 0.5));
    out.gbuffer1 = select(vec4f(n_out.xy, rough_out, n_out.a), n_out, frame.normals.x > 0.5);
    out.gbuffer2 = vec4f(metal_out, orig2.g, orig2.b, orig2.a);
    out.mask = vec4u(1u);
    return out;
}
