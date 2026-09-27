// Превью меша для Content Browser (этап 9c): оффскрин-рендер 128² с
// фиксированной орбит-камерой и простым ламберт-освещением. Пайплайн
// самодостаточен (без #import): вершина — общий формат движка
// (pos.xyz, normal.xyz, uv.xy), юниформ — одна матрица view_proj.

struct PreviewUniforms {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> u: PreviewUniforms;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
};

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(1) normal: vec3<f32>) -> VsOut {
    var out: VsOut;
    out.clip = u.view_proj * vec4<f32>(position, 1.0);
    out.normal = normal;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    // Ключевой свет сверху-спереди + заполняющий снизу-сзади: силуэт и
    // форма читаются при любой ориентации модели.
    let key = max(dot(n, normalize(vec3<f32>(0.45, 0.85, 0.35))), 0.0);
    let fill = max(dot(n, normalize(vec3<f32>(-0.4, -0.2, 0.6))), 0.0);
    let albedo = vec3<f32>(0.68, 0.71, 0.76);
    let col = albedo * (0.22 + 0.75 * key + 0.18 * fill);
    return vec4<f32>(col, 1.0);
}
