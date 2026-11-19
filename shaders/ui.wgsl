// Игровой UI (Этап 1, docs/ui.md): квады из атласа (глифы + белый пиксель
// для заливок) с tint. Вершина: pos в пикселях viewport (y вниз) — конверсия
// в NDC делает render-пасс (знает target size); uv — в атласе; color —
// прямой RGBA-tint; extra — (msdf-флаг, screen px_range).
//
// Premultiply в шейдере: атлас хранит прямую альфу, бленд таргета —
// ONE / ONE_MINUS_SRC_ALPHA (premultiplied), поэтому fs отдаёт
// rgb = tint.rgb * a_total, a = a_total.
//
// MSDF (волна 3, docs/ui.md): плашка хранит трёхканальное поле расстояний
// (RGB), альфа берётся median-триселектом ПОСЛЕ билинейного сэмпла
// (паритет с CPU-растром graphon_ui::rasterize):
//   a = clamp(0.5 + (median − 0.5)·range); rgb = tint (поля — не цвет).

struct UiVertOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) extra: vec2f,
}

@vertex
fn vs_ui(
    @location(0) pos: vec2f,
    @location(1) uv: vec2f,
    @location(2) color: vec4f,
    @location(3) extra: vec2f,
) -> UiVertOut {
    var out: UiVertOut;
    out.pos = vec4f(pos, 0.0, 1.0);
    out.uv = uv;
    out.color = color;
    out.extra = extra;
    return out;
}

@group(0) @binding(0) var atlas_tex: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

/// Среднее из трёх без сортировки (паритет median3 в render.rs).
fn median3(a: f32, b: f32, c: f32) -> f32 {
    return max(min(a, b), min(max(a, b), c));
}

@fragment
fn fs_ui(in: UiVertOut) -> @location(0) vec4f {
    let t = textureSample(atlas_tex, atlas_sampler, in.uv);
    var a: f32;
    var rgb: vec3f;
    if (in.extra.x > 0.5) {
        // MSDF-плашка: median полей → альфа, цвет из тинта.
        let m = median3(t.r, t.g, t.b);
        a = clamp((m - 0.5) * in.extra.y + 0.5, 0.0, 1.0) * in.color.a;
        rgb = in.color.rgb;
    } else {
        a = t.a * in.color.a;
        rgb = t.rgb * in.color.rgb;
    }
    return vec4f(rgb * a, a);
}
