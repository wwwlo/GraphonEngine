// Forward depth-fill для masked-заливки gbuffer (пасс forward_lit, 2026-11-11):
// SG-инстансы render_path=Forward рисуются в gbuffer-пассе ЭТИМ шейдером —
// материал + alpha-срез (для контура глубины), дёшево: без шейдинга. Пишутся
// velocity (TAA), mask (id-валидация) и gbuffer1 — oct-нормаль view +
// roughness (Э2 v2: GTAO, normal-offset марша теней и TAA-валидация читают
// нормаль листвы, а не фоновую; gbuffer0/2 остаются фоновыми —
// deferred-мусор под forward-пикселями перекрывается forward_lit). Тело
// материала — между маркерами %SG_BEGIN%/%SG_END% (кодоген заменяет блоком
// графа, как у mesh.wgsl/mesh_forward.wgsl); без графа дефолтное тело =
// семантика mesh_forward.wgsl.
//
// Биндинги: группа 0 — кадровая; группа 1 — световой набор shading.wgsl
// (не читается fill-эпилогом, но декларации живут в импорте — биндим тот
// же набор); группа 2 — геометрия (bgl_geometry_sg для графовых ресурсов).

#import "common.wgsl"
#import "objects.wgsl"
#import "morph.wgsl"
#import "shading.wgsl"

@group(2) @binding(0) var<storage, read> instances: array<Object>;
@group(2) @binding(1) var<storage, read> cull: array<u32>;
@group(2) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;
// Палитра прошлого кадра: скелетная составляющая velocity (SSR/TAA).
@group(2) @binding(25) var<storage, read> prev_skin_mats: array<mat4x4f>;

@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(7) var material_sampler_clamp: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(6) color: vec4f,
};

struct VsInSkin {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) tangent: vec4f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @location(6) color: vec4f,
};

fn skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return skin_mats[base + joints.x] * weights.x
         + skin_mats[base + joints.y] * weights.y
         + skin_mats[base + joints.z] * weights.z
         + skin_mats[base + joints.w] * weights.w;
}

fn prev_skin_matrix(base: u32, joints: vec4u, weights: vec4f) -> mat4x4f {
    return prev_skin_mats[base + joints.x] * weights.x
         + prev_skin_mats[base + joints.y] * weights.y
         + prev_skin_mats[base + joints.z] * weights.z
         + prev_skin_mats[base + joints.w] * weights.w;
}

// varying'и — как у mesh_forward.wgsl (общий vertex_layout).
struct VsOutForward {
    @invariant @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) clip_now: vec4f,
    @location(3) clip_prev: vec4f,
    @location(4) @interpolate(flat) obj: u32,
    @location(5) uv: vec2f,
    @location(6) tangent: vec4f,
    @location(7) color: vec4f,
    @location(8) local: vec3f,
    //%SG_VSOUT_EXTRA%
};

@vertex
fn vs_mesh(in: VsIn, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> VsOutForward {
    let oi = cull[ii];
    let object = instances[oi];
    var vs_pos = morph_position(object,vi,in.pos,false);
    let morph_motion = morph_position(object,vi,in.pos,true)-vs_pos;
    var vs_nrm = morph_normal(object,vi,in.normal);
    var vs_tan = morph_tangent(object,vi,in.tangent.xyz);
    var vs_prev_pos = vs_pos + morph_motion;
    var vs_prev_nrm = vs_nrm;
    var vs_prev_tan = vs_tan;
    let graphon_tangent_sign = in.tangent.w;
    let graphon_composition_word = bitcast<u32>(object.params5.y);
    let graphon_is_deformable = object.params5.z < -1.5;
    var graphon_history_valid = select(
        1u,
        0u,
        graphon_is_deformable && (graphon_composition_word & 0x80000000u) != 0u,
    );
    let graphon_topology_generation =
        select(0u, graphon_composition_word & 0x7fffffffu, graphon_is_deformable);
    let graphon_previous_topology_generation = graphon_topology_generation;
    let graphon_tear_side = select(0u, vi, graphon_is_deformable);
    let graphon_previous_tear_side = graphon_tear_side;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutForward;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.clip_now = out.pos;
    out.clip_prev = select(out.clip_now, frame.prev_view_proj * object.prev_model * vec4f(vs_prev_pos, 1.0), graphon_history_valid != 0u);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

@vertex
fn vs_mesh_skinned(in: VsInSkin, @builtin(instance_index) ii: u32, @builtin(vertex_index) vi: u32) -> VsOutForward {
    let oi = cull[ii];
    let object = instances[oi];
    let base = u32(object.info.y);
    let skin = skin_matrix(base, in.joints, in.weights);
    var vs_pos = (skin * vec4f(morph_position(object,vi,in.pos,false), 1.0)).xyz;
    var vs_nrm = (skin * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz;
    var vs_tan = (skin * vec4f(morph_tangent(object,vi,in.tangent.xyz), 0.0)).xyz;
    let prev_pos = (prev_skin_matrix(base, in.joints, in.weights) * vec4f(morph_position(object,vi,in.pos,true), 1.0)).xyz;
    var vs_prev_pos = prev_pos;
    var vs_prev_nrm = vs_nrm;
    var vs_prev_tan = vs_tan;
    let graphon_tangent_sign = in.tangent.w;
    let graphon_composition_word = bitcast<u32>(object.params5.y);
    let graphon_is_deformable = object.params5.z < -1.5;
    var graphon_history_valid = select(
        1u,
        0u,
        graphon_is_deformable && (graphon_composition_word & 0x80000000u) != 0u,
    );
    let graphon_topology_generation =
        select(0u, graphon_composition_word & 0x7fffffffu, graphon_is_deformable);
    let graphon_previous_topology_generation = graphon_topology_generation;
    let graphon_tear_side = select(0u, vi, graphon_is_deformable);
    let graphon_previous_tear_side = graphon_tear_side;
    //%SG_VS_BEGIN%
    //%SG_VS_END%
    let world = object.model * vec4f(vs_pos, 1.0);
    var out: VsOutForward;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(vs_nrm, 0.0)).xyz);
    out.tangent = vec4f(
        normalize((object.normal_mat * vec4f(vs_tan, 0.0)).xyz),
        in.tangent.w,
    );
    out.clip_now = out.pos;
    out.clip_prev = select(out.clip_now, frame.prev_view_proj * object.prev_model * vec4f(vs_prev_pos, 1.0), graphon_history_valid != 0u);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

// Complete Forward geometry data: target 0 (emissive light) is masked off;
// targets 1/2/3 are albedo, normal/roughness, metallic/shading model; the
// remaining targets hold velocity, identity and SSS for SSR/GI/TAA.
struct ForwardFillOut {
    // g0 пишется только в режимах RG16/RGB10A2: там шероховатость живёт в
    // g0.a (у GBuffer1 нет своего канала — см. common.wgsl pack_gbuffer1), и
    // fill обязан дать паритет main-view. WebGPU требует output на каждый
    // writable attachment — таргет 1 writable только в этих режимах.
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) gbuffer2: vec4f,
    @location(4) velocity: vec4f,
    @location(6) sss_profile: vec4u,
    @location(5) mask: vec4u,
};

// Stable conservative coverage for Two-Phase MAX Hi-Z. Hashed alpha
// contributes only where coverage is fully opaque for every stochastic phase.
fn occlusion_alpha_cut(object: Object, coverage: f32) {
    if (object.params3.w <= 0.0) {
        return;
    }
    if (object.params6.y > 0.5) {
        if (coverage < 1.0) {
            discard;
        }
    } else if (coverage < object.params3.w) {
        discard;
    }
}

@fragment
fn fs_forward_fill(in: VsOutForward, @builtin(front_facing) ff: bool) -> ForwardFillOut {
    let object = instances[in.obj];
    let geom_n = select(-in.normal, in.normal, ff);
    // Материал — дефолтное тело mesh_forward.wgsl (%SG_BEGIN%/%SG_END% —
    // кодоген подменяет блоком графа). Отличие эпилога: без шейдинга —
    // срез альфы, velocity/mask и gbuffer1 (нормаль, Э2 v2).
    //%SG_BEGIN%
    var albedo = object.albedo.rgb;
    var alpha = 1.0;
    var sg_rough = object.params.x;
    var sg_metal = object.params.y;
    let layer = i32(object.info.w + 0.5);
    if (object.params.w > 0.5 && layer == 0) {
        let n = abs(normalize(in.normal));
        let uv_xy = select(
            vec2f(in.world.x, in.world.z),
            vec2f(in.world.y, in.world.z),
            n.x > n.y,
        );
        let uv = select(uv_xy, vec2f(in.world.x, in.world.y), n.z > max(n.x, n.y));
        let c = floor(uv.x * 1.5) + floor(uv.y * 1.5);
        let k = select(0.32, 0.85, fract(c * 0.5) < 0.5);
        albedo = vec3f(k);
    } else {
        let tex = textureSample(material_tex, material_sampler, in.uv, layer);
        albedo = albedo * tex.rgb;
        alpha = tex.a;
        // Alpha LOD floor (hashed, хелпер — alpha_hash.wgsl): паритет
        // mesh.wgsl/deferred — альфа среза с полом LOD при магнификации,
        // микродеталь альфы вблизи не сыплется (rgb резким остаётся).
        if (object.params3.w > 0.0 && object.params6.y > 0.5 && layer > 0) {
            let texel = vec2f(textureDimensions(material_tex, 0));
            alpha = textureSampleLevel(
                material_tex, material_sampler, in.uv, layer, alpha_cut_lod(in.uv, texel),
            ).a;
        }
    }
    albedo = albedo * in.color.rgb;
    alpha = alpha * in.color.a;
    let sg_albedo = albedo;
    let sg_alpha = alpha;
    let e_layer = i32(object.params3.z + 0.5);
    let e_tex = textureSample(material_tex, material_sampler, in.uv, e_layer);
    let sg_emissive = select(albedo, e_tex.rgb, e_layer > 0) * object.params.z;
    let mr_layer = i32(object.params3.y + 0.5);
    let mr_tex = textureSample(material_data_tex, material_sampler, in.uv, mr_layer);
    sg_rough = sg_rough * select(1.0, mr_tex.g, mr_layer > 0);
    sg_metal = sg_metal * select(1.0, mr_tex.b, mr_layer > 0);
    // Нормаль-карта fill'у не нужна (шейдинга нет), но контракт ноды
    // требует sg_normal: эпилог TBN (SURFACE_EPILOGUE) всё равно
    // дописывается кодогеном — читаем map_n без ветвлений, результат
    // игнорируется. dpdx-дисциплина сохранена (всё до discard).
    let sg_t1 = dpdx(in.world);
    let sg_t2 = dpdy(in.world);
    let sg_u1 = dpdx(in.uv);
    let sg_u2 = dpdy(in.uv);
    let sg_tan_raw = sg_t1 * sg_u2.y - sg_t2 * sg_u1.y;
    let sg_bit_raw = sg_t2 * sg_u1.x - sg_t1 * sg_u2.x;
    let t0 = sg_tan_raw - geom_n * dot(sg_tan_raw, geom_n);
    let sg_tan = select(normalize(cross(geom_n, normalize(sg_bit_raw))), normalize(t0), length(t0) > 1e-9);
    let b0 = sg_bit_raw - geom_n * dot(sg_bit_raw, geom_n) - sg_tan * dot(sg_bit_raw, sg_tan);
    let sg_bit = select(normalize(cross(geom_n, sg_tan)), normalize(b0), length(b0) > 1e-9);
    let n_layer = i32(object.params3.x + 0.5);
    let map_n = textureSample(material_data_tex, material_sampler, in.uv, n_layer).rgb * 2.0 - 1.0;
    let tan_w = normalize(in.tangent.xyz);
    let map_tbn = mat3x3f(tan_w, in.tangent.w * normalize(cross(geom_n, tan_w)), geom_n);
    let map_n_world = normalize(map_tbn * map_n);
    let sg_normal = select(
        vec3f(0.0, 0.0, 1.0),
        vec3f(dot(map_n_world, sg_tan), dot(map_n_world, sg_bit), dot(map_n_world, geom_n)),
        n_layer > 0,
    );
    // Хвост SURFACE_EPILOGUE: в графовом блоке кодоген дописывает тот же
    // эпилог (sg_n/n_view) внутри маркеров — пост-маркерный эпилог читает
    // n_view в обоих случаях (запись gbuffer1, Э2 v2).
    let sg_n_world = normalize(sg_tan * sg_normal.x + sg_bit * sg_normal.y + geom_n * sg_normal.z);
    let sg_n = select(geom_n, sg_n_world, any(sg_normal != vec3f(0.0, 0.0, 1.0)));
    let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;
    let sg_translucency = object.params2.x;
    let sg_shading_model = 0.0;
    let sg_subsurface_weight = sg_translucency;
    let sg_subsurface_color = vec3f(1.0);
    let sg_subsurface_radius = 0.035;
    let sg_thickness = 0.0;
    let sg_custom_diffuse = vec3f(0.0);
    //%SG_END%

    // Срез альфы — как mesh_forward.wgsl (cutoff | hashed по params6).
    if (object.params3.w > 0.0) {
        if (object.params6.y > 0.5) {
            if (!guide_alpha_keep(sg_alpha, in.world)) {
                discard;
            }
        } else if (sg_alpha < object.params3.w) {
            discard;
        }
    }

    // gbuffer1 (Э2 v2): нормаль листвы для GTAO, normal-offset марша теней
    // и TAA-валидации. Формат записи бит-в-бит mesh.wgsl fs_gbuffer
    // (pack_gbuffer1: кодировка + дизер ±½LSB по режиму frame.normals.x).
    // n_view определён телом материала: графовый блок — кодогенным эпилогом
    // TBN (SURFACE_EPILOGUE внутри маркеров), дефолтное тело — своим хвостом.
    // rough — реальная материала (контракт тела), паритет с main-view.
    let rough = clamp(sg_rough, 0.045, 1.0);
    let ndc_now = in.clip_now.xy / in.clip_now.w;
    let ndc_prev = in.clip_prev.xy / in.clip_prev.w;
    var out: ForwardFillOut;
    out.gbuffer0 = vec4f(sg_albedo, select(1.0, rough, frame.normals.x > 0.5));
    out.gbuffer1 = pack_gbuffer1(dither_guide_normal(n_view), rough, in.pos.xy);
    // Keep Forward PBR and shading metadata in sync with mesh.wgsl. Without
    // this SSR and GI would read the hidden deferred surface behind Forward.
    out.gbuffer2 = vec4f(
        clamp(sg_metal, 0.0, 1.0), 0.04,
        clamp(sg_shading_model * 0.5, 0.0, 1.0),
        clamp(sg_translucency, 0.0, 1.0),
    );
    out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);
    // Паритет с mesh.wgsl fs_gbuffer: бит 30 — hashed alpha (релаксация
    // TAA-валидации), бит 31 — forward-проход, id — биты 1..29 (>> 1u).
    var mask_val = (bitcast<u32>(object.params4.w) << 1u) | MASK_BIT_FORWARD;
    // Биты 25..29 — код reflection-пробы объекта (паритет mesh.wgsl).
    mask_val |= (bitcast<u32>(object.params6.w) & MASK_PROBE_MASK) << MASK_PROBE_SHIFT;
    if (object.params3.w > 0.0 && object.params6.y > 0.5) {
        mask_val |= MASK_BIT_ALPHA_HASH;
    }
    out.mask = vec4u(dither_guide_mask(mask_val, sg_alpha, in.world));
    out.sss_profile = pack_sss_profile(
        sg_subsurface_weight, sg_subsurface_color,
        sg_subsurface_radius, sg_thickness,
        select(vec3f(0.0), sg_custom_diffuse, sg_shading_model >= 0.25),
    );
    return out;
}
