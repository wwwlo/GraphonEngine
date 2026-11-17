// Игровой UI (Этап 1, docs/ui.md): квады из атласа (глифы + белый пиксель
// для заливок) с tint. Вершина: pos в пикселях viewport (y вниз) — конверсия
// в NDC делает render-пасс (знает target size); uv — в атласе; color —
// прямой RGBA-tint.
//
// Premultiply в шейдере: атлас хранит прямую альфу, бленд таргета —
// ONE / ONE_MINUS_SRC_ALPHA (premultiplied), поэтому fs отдаёт
// rgb = tex.rgb * tint.rgb * a_total, a = tex.a * tint.a.

struct UiVertOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
}

@vertex
fn vs_ui(
    @location(0) pos: vec2f,
    @location(1) uv: vec2f,
    @location(2) color: vec4f,
) -> UiVertOut {
    var out: UiVertOut;
    out.pos = vec4f(pos, 0.0, 1.0);
    out.uv = uv;
    out.color = color;
    return out;
}

@group(0) @binding(0) var atlas_tex: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@fragment
fn fs_ui(in: UiVertOut) -> @location(0) vec4f {
    let t = textureSample(atlas_tex, atlas_sampler, in.uv);
    let a = t.a * in.color.a;
    return vec4f(t.rgb * in.color.rgb * a, a);
}
