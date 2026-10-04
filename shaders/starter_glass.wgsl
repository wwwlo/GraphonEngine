// Стартер рукописного glass-шейдера (SG16): forward-прозрачный материал.
// Класс — entry vs_glass + fs_glass; лейауты: group(0) = bgl_frame,
// group(1) = bgl_glass_sg (instances g1b0, cull g1b1, scene_color g1b2,
// g_depth g1b3, linear_sampler g1b4, sg_params g1b5).
// Выход fs — один RGBA16F (color replace: фон уже в scene_color за стеклом),
// глубина read-only — прозрачные её не пишут (velocity тоже не пишется).

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
@group(1) @binding(1) var<storage, read> cull: array<u32>;
@group(1) @binding(2) var scene_color: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var linear_sampler: sampler;

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
};

struct GlassVsOut {
    @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) @interpolate(flat) obj: u32,
    @location(3) uv: vec2f,
};

@vertex
fn vs_glass(in: VsIn, @builtin(instance_index) ii: u32) -> GlassVsOut {
    let oi = cull[ii];
    let object = instances[oi];
    let world = object.model * vec4f(in.pos, 1.0);
    var out: GlassVsOut;
    out.pos = frame.view_proj * world;
    out.world = world.xyz;
    out.normal = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    out.obj = oi;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_glass(in: GlassVsOut) -> @location(0) vec4f {
    // ← Здесь свой код. Пример: подкрашенная копия сцены позади пикселя.
    let uv = in.pos.xy / vec2f(textureDimensions(g_depth));
    let behind = textureSampleLevel(scene_color, linear_sampler, uv, 0.0).rgb;
    let n = normalize(in.normal);
    // Голубое стекло с френелем по наклону нормали к камере.
    let facing = max(dot(n, normalize(frame.camera_pos.xyz - in.world)), 0.0);
    let tint = mix(vec3f(0.25, 0.55, 0.75), vec3f(0.6, 0.8, 0.95), facing);
    return vec4f(mix(behind, tint, 0.45), 1.0);
}
