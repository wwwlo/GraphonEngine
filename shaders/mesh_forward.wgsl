// Forward-пасс непрозрачных forward-материалов (пасс forward_lit, 2026-11-11):
// shading поверхности во фрагменте тем же кодом, что deferred-пасс
// (shaders/shading.wgsl), материал — дефолтное тело mesh.wgsl. Пиксели
// перезаписывают gi_applied (Load) поверх deferred-результата: gbuffer их
// рисовал masked-заливкой (depth/velocity/mask), цветной мусор под ними
// гасится здесь. Туман и TAA достаются штатно (пасс стоит между gi_apply
// и volumetric_fog; velocity/id уже в таргетах).
//
// Биндинги: группа 0 — кадровая (frame/material-массивы, как mesh.wgsl);
// группа 1 — световой набор shading.wgsl (b5..b9, b12 + probes b10/b11);
// группа 2 — геометрия (инстансы/cull/скин), те же лейауты bgl_geometry.
// Дискipline dpdx: весь материал (включая TBN) считается ДО alpha-discard —
// производные обязаны быть в uniform control flow.

#import "common.wgsl"
#import "objects.wgsl"
#import "skin_palette.wgsl"
#import "skin_palette_history.wgsl"
#import "morph.wgsl"
#import "sss_surface_lighting.wgsl"
#import "forward_receiver.wgsl"

@group(1) @binding(4) var forward_diffused: texture_2d<f32>;

@group(2) @binding(0) var<storage, read> instances: array<Object>;
@group(2) @binding(1) var<storage, read> cull: array<u32>;
// Палитра скиннинга (этап 13c): база блока инстанса — в Object.info.y.
@group(2) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;
// Палитра прошлого кадра: скелетная составляющая velocity (SSR/TAA).
@group(2) @binding(25) var<storage, read> prev_skin_mats: array<mat4x4f>;

// Альбедо/emissive-текстуры материалов (этап 7b): слой в info.w /
// params3.z. Карты данных (44b): normal/MR — ЛИНЕЙНЫЙ массив (слои
// params3.x/.y). Сэмплер общий; clamp-вариант (SG26e) для графовых нод.
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(7) var material_sampler_clamp: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

// Mesh blend (depth fade): копия prepass-глубины без fade-инстансов
// (стадия fade_depth_copy) — scene-z для mesh_blend_fade. Группа 3 (после
// geometry на 2): только у forward_lit-пайплайнов; planar-зеркало идёт
// entry fs_forward_planar без этого биндинга (его 3-групповой layout
// fade_depth не объявляет — неиспользуемый биндинг не требуется).
@group(3) @binding(0) var fade_depth: texture_depth_2d;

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

// varying'и — те же, что у mesh.wgsl (общий vertex_layout и SG-маркеры
// %SG_VSOUT_EXTRA%/%SG_VSOUT_INIT% для будущего forward-класса графов).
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
    out.tangent = surface_world_tangent(object.model, vs_tan, in.tangent.w);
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
    let slots = skin_joint_slots(object.info.y, in.joints, in.weights);
    let skin = skin_matrix(slots, in.weights);
    var vs_pos = (skin * vec4f(morph_position(object,vi,in.pos,false), 1.0)).xyz;
    var vs_nrm = (skin * vec4f(morph_normal(object,vi,in.normal), 0.0)).xyz;
    var vs_tan = (skin * vec4f(morph_tangent(object,vi,in.tangent.xyz), 0.0)).xyz;
    let prev_pos = (prev_skin_matrix(slots, in.weights) * vec4f(morph_position(object,vi,in.pos,true), 1.0)).xyz;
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
    out.tangent = surface_world_tangent(object.model, vs_tan, in.tangent.w * surface_transform_handedness(skin));
    out.clip_now = out.pos;
    out.clip_prev = select(out.clip_now, frame.prev_view_proj * object.prev_model * vec4f(vs_prev_pos, 1.0), graphon_history_valid != 0u);
    out.obj = oi;
    out.uv = in.uv;
    out.color = in.color;
    out.local = vs_pos;
    //%SG_VSOUT_INIT%
    return out;
}

@fragment
fn fs_forward(in: VsOutForward, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    // Mesh blend: fade-фактор считается ЗДЕСЬ (а не в impl) — entry
    // fs_forward_planar не ссылается на fade_depth, и его 3-групповой
    // layout (planar-зеркало, SG forward-варианты) остаётся валидным.
    let object = instances[in.obj];
    let fade = forward_mesh_fade(fade_depth, object.params6.z, in.pos);
    return fs_forward_impl(in, ff, fade);
}

// Planar-зеркало и SG forward-варианты: тот же шейдинг без mesh blend
// (fade_depth снята с главной камеры — чужие пиксельные координаты зеркала
// дали бы мусорный fade; fade-меши в отражении целые — принятое
// ограничение). fade = 1.0 — умножение бит-точно, поведение прежнее.
@fragment
fn fs_forward_planar(in: VsOutForward, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    return fs_forward_impl(in, select(ff, !ff, frame.sky.z < 0.0), 1.0);
}

struct ForwardSssTargets {
    @location(0) color: vec4f,
    @location(1) diffuse: vec4f,
    @location(2) profile: vec4u,
}
var<private> late_sss_split: bool;
var<private> late_sss_source: vec4f;
var<private> late_sss_profile: vec4u;

@fragment
fn fs_forward_split(in: VsOutForward, @builtin(front_facing) ff: bool) -> ForwardSssTargets {
    late_sss_split = true;
    let object = instances[in.obj];
    let fade = forward_mesh_fade(fade_depth, object.params6.z, in.pos);
    let shaded = fs_forward_impl(in, ff, fade);
    return ForwardSssTargets(shaded, late_sss_source, late_sss_profile);
}

fn fs_forward_impl(in: VsOutForward, ff: bool, fade: f32) -> vec4f {
    let object = instances[in.obj];
    // Двусторонность — как в mesh.wgsl (UE Two Sided Foliage): бэкфейс
    // разворачивает нормаль к зрителю.
    let geom_n = select(-in.normal, in.normal, select(ff, PBR_SURVIVING_FACE == 1u, PBR_SURVIVING_FACE != 0u));
    let sg_frame = surface_tangent_frame(geom_n, in.normal, in.tangent, in.world, in.uv);
    // Материал — дефолтное тело mesh.wgsl (%SG_BEGIN%/%SG_END% оставлены
    // маркерами для forward-класса шейдер-графов). Отличия эпилога: shading
    // model кастомного освещения (SG12) здесь не читается — forward-путь
    // всегда шейдит движком.
    //%SG_BEGIN%
    var albedo = object.albedo.rgb;
    var alpha = 1.0;
    var sg_rough = object.params.x;
    var sg_metal = object.params.y;
    let layer = i32(object.info.w + 0.5);
    if (object.params.w > 0.5 && layer == 0) {
        // Процедурная шахматка — как mesh.wgsl (world XZ по доминантной оси).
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
        // Альбедо-текстура: sRGB-декод цвета; альфа — линейная маска среза.
        let tex = textureSample(material_tex, material_sampler, in.uv, layer);
        albedo = albedo * tex.rgb;
        alpha = tex.a;
        // Alpha LOD floor (hashed, хелпер — alpha_hash.wgsl): паритет
        // mesh.wgsl/deferred — альфа среза с полом LOD при магнификации,
        // микродеталь альфы вблизи не сыплется (rgb резким остаётся).
        if (object.params3.w > 0.0 && object.params6.y > 0.5 && layer > 0) {
            let texel = vec2f(sg_material_dimensions(material_tex, layer, 0u));
            alpha = textureSampleLevel(
                material_tex, material_sampler, in.uv, layer, alpha_cut_lod(in.uv, texel),
            ).a;
        }
    }
    // Vertex paint (П4): мультипликатор альбедо и альфы.
    albedo = albedo * in.color.rgb;
    alpha = alpha * in.color.a;
    let sg_albedo = albedo;
    let sg_alpha = alpha;
    // Emissive-карта (44b): RGB × интенсивность; без карты — albedo × интенсивность.
    let e_layer = i32(object.params3.z + 0.5);
    let e_tex = textureSample(material_tex, material_sampler, in.uv, e_layer);
    let sg_emissive = select(albedo, e_tex.rgb, e_layer > 0) * object.params.z;
    // MR-карта (44b): G = шероховатость, B = металличность (glTF).
    let mr_layer = i32(object.params3.y + 0.5);
    let mr_tex = textureSample(material_data_tex, material_sampler, in.uv, mr_layer);
    sg_rough = sg_rough * select(1.0, mr_tex.g, mr_layer > 0);
    sg_metal = sg_metal * select(1.0, mr_tex.b, mr_layer > 0);
    let n_layer = i32(object.params3.x + 0.5);
    let map_n = sg_material_normal(material_data_tex, n_layer,
        textureSample(material_data_tex, material_sampler, in.uv, n_layer).rgb);
    let sg_normal = select(vec3f(0.0, 0.0, 1.0), map_n, n_layer > 0);
    let sg_n = surface_normal_to_world(sg_frame, sg_normal);
    // Просвечивание (backlight): маска из записи инстанса (params2.x —
    // «Пропускание» × «Сила просвета», как gbuffer2.a у deferred).
    let sg_shading_model = 0.0;
    let sg_translucency = object.params2.x;
    let sg_subsurface_weight = sg_translucency;
    let sg_subsurface_color = vec3f(1.0);
    let sg_subsurface_radius = 0.035;
    let sg_thickness = 0.0;
    let sg_custom_diffuse = vec3f(0.0);
    //%SG_END%

    // Срез альфы (листва): режимы материала (params6.y): 0 — жёсткий порог
    // params3.w; 1 — hashed alpha test (Wyman'17 scaled: хэш-порог на
    // мировой сетке, покрытие сохраняется на дистанции — дальняя листва не
    // «взрывается» в точки; остаточный шум добирает TAA). Паритет с
    // deferred (mesh.wgsl) и тенями — общий alpha_hash.wgsl.
    // Mesh blend: покрытие домножается на fade (при fade_distance = 0
    // множитель ровно 1.0 — бит-паритет); гейт взводится и по params6.z.
    if (object.params3.w > 0.0 || object.params6.z > 0.0) {
        if (object.params6.y > 0.5) {
            if (!frame_hashed_alpha_keep(sg_alpha * fade, in.world)) {
                discard;
            }
        } else if (sg_alpha * fade < object.params3.w) {
            discard;
        }
    }

    if (!skin_lod_keep(object.params4.z, in.pos.xy)) { discard; }
    // Шейдинг — shading.wgsl (паритет с deferred_light): солнце по
    // накопленному shadow_vis, точечные по кластерам с тенями атласа,
    // ambient APV/hemi, просвет backlight'ом.
    // Геометрия под водой в зеркальном кадре отсекается oblique
    // near-plane (stage/frame_data.rs::oblique_near_plane) — спец-код
    // здесь не нужен.
    let screen_uv = in.pos.xy * frame.viewport.zw;
    let pixel = vec2i(in.pos.xy);
    let mask = forward_surface_mask(pixel);
    let object_id = bitcast<u32>(object.params4.w);
    let receiver = forward_decal_material(pixel, mask, object_id,
        ForwardDecalMaterial(sg_albedo, sg_n, sg_rough, sg_metal));
    let n = receiver.normal;
    let v = normalize(frame.camera_pos.xyz - in.world);
    let view_dist = -(frame.view * vec4f(in.world, 1.0)).z;
    let rough = clamp(receiver.roughness, 0.045, 1.0);
    let metal = clamp(receiver.metallic, 0.0, 1.0);
    let albedo_rgb = receiver.albedo;
    let f0 = mix(vec3f(0.04), albedo_rgb, metal);
    let custom = sg_shading_model >= 0.25;
    let packed = pack_sss_profile(sg_subsurface_weight, sg_subsurface_color,
        sg_subsurface_radius, sg_thickness, select(vec3f(0.0), sg_custom_diffuse, custom));
    let profile = unpack_sss_profile(packed, sg_translucency);
    let trans = sss_transmission(sg_translucency, profile);
    let weight = profile.weight * select(1.0 - metal, 1.0, custom);
    let forward_relief_visibility = 1.0;
    let owner = forward_matches_receiver(mask, object_id);
    var filtered = vec4f(0.0);
    if (!late_sss_split && weight > 0.0 && owner) {
        // Neutral inputs are 1x1 on skipped/unsupported passes; robust OOB alpha is backend-dependent.
        let q = min(pixel, vec2i(textureDimensions(forward_diffused)) - vec2i(1));
        filtered = textureLoad(forward_diffused, q, 0);
    }
    // A non-matching coplanar surface cannot split into the visible receiver's profile.
    if (late_sss_split && !owner) { discard; }
    if (late_sss_split) { late_sss_profile = with_relief_visibility(packed, forward_relief_visibility); }
    var result = sg_emissive;
    if (weight > 0.0 && (late_sss_split || filtered.a > 0.0)) {
        var parts = SssLightParts(sg_custom_diffuse * (1.0 - weight), sg_custom_diffuse, weight);
        if (!custom) {
            let ao = combine_ao(textureSampleLevel(ssao_tex, linear_sampler, screen_uv, 0.0).r, screen_uv);
            parts = sss_weighted_light(in.world, n, v, view_dist, screen_uv, albedo_rgb, metal,
                rough, f0, ao, trans, weight, forward_relief_visibility);
        }
        result += parts.local + filtered.rgb;
        if (late_sss_split) { late_sss_source = vec4f(parts.diffuse, parts.weight); }
    } else if (custom) {
        // Authored direct/custom diffuse already contains its lighting. No second stock BRDF.
        result += sg_custom_diffuse;
    } else {
        let ao = combine_ao(textureSampleLevel(ssao_tex, linear_sampler, screen_uv, 0.0).r, screen_uv);
        if (frame.sun_dir.w > 0.0) {
            result += sun_lighting(n, normalize(frame.sun_dir.xyz), v, f0, rough, albedo_rgb, metal, trans, in.world, view_dist, screen_uv);
        }
        result += clustered_contact_points(screen_uv, view_dist, in.world, n, v, f0, rough, albedo_rgb, metal, trans);
        result += deferred_ambient_lighting(in.world, n, v, albedo_rgb, metal, rough, f0, ao);
    }
    return vec4f(result, 1.0);
}

// Default uses the original two-sided normal; one-sided stock PSOs know the surviving face.
override PBR_SURVIVING_FACE: u32 = 0u;
