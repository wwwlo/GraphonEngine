// Мировой канвас (Этап 4.10): квад с текстурой бейка world-UI в сцене.
// Пасс идёт после gi_apply (паритет частиц): пишет в gi_applied с Load —
// квад честно попадает в объёмный туман и преломления стекла. Depth
// read-only: квад прозрачный (premultiplied-бленд как у ui.wgsl).
//
// Квад — тот же VB, что у частиц (particle_quad: 2 треугольника, corner
// ±0.5 в XY). Матрица квада — uniform: world_transform сущности-носителя,
// домноженная масштабом габарита canvas.world_size (метры).

#import "common.wgsl"

@group(1) @binding(0) var ui_tex: texture_2d<f32>;
@group(1) @binding(1) var ui_sampler: sampler;

// Матрицы НЕ читаем в VS: uniform буфер биндинга (1,2) на vertex-стадии
// этого пайплайна читался нулями (frame.view_proj тут же читается штатно —
    // драйверная кривизна компоновки биндингов). Клип-пространство считает
// CPU (пасс пишет 6 вершин clip+uv в ui_world_clip_buffer), VS — проходной.
struct UiWorldVsIn {
    @location(0) clip: vec4f, // клип-пространство (view_proj·model·corner)
    @location(1) uv: vec2f,
};

struct UiWorldVsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_ui_world(in: UiWorldVsIn) -> UiWorldVsOut {
    var out: UiWorldVsOut;
    out.pos = in.clip;
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_ui_world(in: UiWorldVsOut) -> @location(0) vec4f {
    // Текстура бейка уже premultiplied (бленд пасса бейка как у ui.wgsl) —
    // бленд квада тот же: ONE / ONE_MINUS_SRC_ALPHA.
    return textureSample(ui_tex, ui_sampler, in.uv);
}
