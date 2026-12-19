// Тесселяция (compute): подразделение треугольников сеткой n×n и выдавливание
// по текстуре высот. CPU-зеркало топологии — crates/graphon_render/src/tess.rs
// (subtriangle_corners и т.д. — править ВМЕСТЕ, юнит-тесты ловят рассинхрон).
//
// Один тред на суб-треугольник: gid.x ∈ [0, tri_count·n²). Без дедупа вершин
// (3·n² вершин на исходный треугольник, identity-индексный буфер) — атрибуты
// барицентрически интерполированы, сетка гладкая, гонок нет.
//
// Нормаль результата — аналитически из градиента высоты (n′ = normalize(
// n − dhdU·T − dhdV·B), T/B из интерполированного тангента) — без межтредовых
// зависимостей и согласованная с смещением.

#import "alpha_hash.wgsl"

struct TessParams {
    // x — фактор n, y — число треугольников источника, z — слой текстуры
    // высот в material_data_tex, w — время (режим Dynamic, волны).
    info: vec4f,
    // x — height_scale (мир. ед. на полную шкалу), y — height_bias,
    // z — uv_tiling, w — reserved.
    disp: vec4f,
    // x — число вершин источника (гард), y — число индексов источника
    // (гард), z/w — reserved.
    src: vec4f,
}

@group(0) @binding(0) var<storage, read> src_v: array<f32>;
@group(0) @binding(1) var<storage, read> src_i: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst_v: array<f32>;
@group(0) @binding(3) var<storage, read_write> dst_i: array<u32>;
// Высота — data-карта: линейный массив normal/MR (material_data_tex).
@group(0) @binding(6) var height_tex: texture_2d_array<f32>;
@group(0) @binding(5) var<uniform> params: TessParams;

// --- Топология (зеркало tess.rs) ---

// Номер строки j линейного индекса ячейки (префикс j·w − j(j−1)/2).
fn row_of(c: u32, width: u32) -> u32 {
    var j = 0u;
    while j + 1u < width + 1u {
        let prefix_next = (j + 1u) * width - j * (j + 1u) / 2u;
        if c < prefix_next {
            break;
        }
        j = j + 1u;
    }
    return j;
}

// Индекс суб-треугольника c ∈ [0, n²) → три целые барицентрические тройки
// (u,v,w), u+v+w=n, обход CCW (прямые первыми, затем перевёрнутые).
fn subtriangle_corners(c: u32, n: u32) -> array<vec3u, 3> {
    let upright = n * (n + 1u) / 2u;
    if c < upright {
        let j = row_of(c, n);
        let i = c - (j * (2u * n + 1u - j) / 2u);
        let w0 = n - i - j;
        return array(vec3u(i, j, w0), vec3u(i + 1u, j, w0 - 1u), vec3u(i, j + 1u, w0 - 1u));
    }
    let c2 = c - upright;
    let rows = n - 1u;
    let j = row_of(c2, rows);
    let i = c2 - (j * (2u * rows + 1u - j) / 2u);
    let w0 = n - i - j;
    return array(vec3u(i + 1u, j, w0 - 1u), vec3u(i + 1u, j + 1u, w0 - 2u), vec3u(i, j + 1u, w0 - 1u));
}

// --- Сэмплинг высоты (textureLoad — сэмплер не нужен) ---

fn height_size(layer: i32) -> vec2u {
    return sg_material_dimensions(height_tex, layer, 0u);
}

// Высота в UV-единицах [0,1): wrap → тексель → load. Гард краёв кламп.
fn height01(u: f32, v: f32) -> f32 {
    let size = height_size(i32(params.info.z));
    let uu = u - floor(u);
    let vv = v - floor(v);
    let px = vec2i(min(i32(uu * f32(size.x)), i32(size.x) - 1),
                   min(i32(vv * f32(size.y)), i32(size.y) - 1));
    return textureLoad(height_tex, px, i32(params.info.z), 0).r;
}

// --- Векторная мелочь (зеркало tess.rs) ---

fn cross3(a: vec3f, b: vec3f) -> vec3f {
    return vec3f(a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x);
}

// T/B из нормали и тангента: Грам-Шмидт, вырожденный/параллельный тангент —
// перпендикуляр от минимальной оси n (как compute_tangents). B — направление
// роста V: w·cross(n, T) — на зеркальных UV-островах cross разворачивается.
fn tangent_frame(n: vec3f, t: vec3f, handedness: f32) -> array<vec3f, 2> {
    var tv = t - dot(t, n) * n;
    if length(tv) < 1e-6 {
        // Ось с минимальной |n| — вектор от неё гарантированно не коллинеарен.
        var v = vec3f(1.0, 0.0, 0.0);
        if abs(n.y) <= abs(n.x) && abs(n.y) <= abs(n.z) {
            v = vec3f(0.0, 1.0, 0.0);
        } else if abs(n.z) <= abs(n.x) && abs(n.z) <= abs(n.y) {
            v = vec3f(0.0, 0.0, 1.0);
        }
        tv = cross3(n, v);
    }
    tv = normalize(tv);
    return array(tv, handedness * cross3(n, tv));
}

// --- Сборка вершины ---

fn src_vert(i: u32) -> array<f32, 16> {
    let b = i * 16u;
    return array(
        src_v[b], src_v[b + 1u], src_v[b + 2u],
        src_v[b + 3u], src_v[b + 4u], src_v[b + 5u],
        src_v[b + 6u], src_v[b + 7u],
        src_v[b + 8u], src_v[b + 9u], src_v[b + 10u], src_v[b + 11u],
        src_v[b + 12u], src_v[b + 13u], src_v[b + 14u], src_v[b + 15u],
    );
}

@compute @workgroup_size(64)
fn cs_tessellate(@builtin(global_invocation_id) gid: vec3u) {
    let n = u32(params.info.x);
    let sub = n * n;
    let tri = gid.x / sub;
    if f32(tri) >= params.info.y {
        return;
    }
    let src_index_count = u32(params.src.y);
    let ii = tri * 3u;
    if ii + 2u >= src_index_count {
        return;
    }
    let src_vert_count = u32(params.src.x);
    let i0 = src_i[ii];
    let i1 = src_i[ii + 1u];
    let i2 = src_i[ii + 2u];
    if i0 >= src_vert_count || i1 >= src_vert_count || i2 >= src_vert_count {
        return;
    }

    let v0 = src_vert(i0);
    let v1 = src_vert(i1);
    let v2 = src_vert(i2);

    let corners = subtriangle_corners(gid.x % sub, n);
    let base = gid.x * 3u; // база выходных вершин = глобальный индекс суб-треуг

    let tiling = params.disp.z;
    let size = height_size(i32(params.info.z));
    let eps = 1.0 / (f32(size.x) * max(tiling, 1e-6));

    for (var k = 0u; k < 3u; k++) {
        let cr = corners[k];
        let w = vec3f(f32(cr.x), f32(cr.y), f32(cr.z)) / f32(n);

        // Барицентрическая интерполяция атрибутов.
        var pos = vec3f(0.0);
        var nrm = vec3f(0.0);
        var uv = vec2f(0.0);
        var tan = vec3f(0.0);
        var tan_w = 0.0;
        var col = vec3f(0.0);
        var alpha = 0.0;
        for (var m = 0u; m < 3u; m++) {
            // Динамическая индексация array запрещена — ветвление по трём.
            var sv: array<f32, 16>;
            if m == 0u {
                sv = v0;
            } else if m == 1u {
                sv = v1;
            } else {
                sv = v2;
            }
            pos += w[m] * vec3f(sv[0], sv[1], sv[2]);
            nrm += w[m] * vec3f(sv[3], sv[4], sv[5]);
            uv += w[m] * vec2f(sv[6], sv[7]);
            tan += w[m] * vec3f(sv[8], sv[9], sv[10]);
            tan_w += w[m] * sv[11];
            col += w[m] * vec3f(sv[12], sv[13], sv[14]);
            alpha += w[m] * sv[15];
        }
        nrm = normalize(nrm);

        // Высота и градиент (центральные разности, мировой наклон = ·scale).
        let tu = uv.x * tiling;
        let tv = uv.y * tiling;
        let h01 = height01(tu, tv);
        let dhd_u = (height01(tu + eps, tv) - height01(tu - eps, tv)) / (2.0 * eps) * params.disp.x;
        let dhd_v = (height01(tu, tv + eps) - height01(tu, tv - eps)) / (2.0 * eps) * params.disp.x;

        let tb = tangent_frame(nrm, tan, tan_w);
        let n2 = normalize(nrm - dhd_u * tb[0] - dhd_v * tb[1]);

        // Выдавливание вдоль исходной нормали; время — синус-фаза (режим
        // Dynamic: волна ±scale, а не дрейф в бесконечность).
        let h = h01 * params.disp.x + params.disp.y + sin(params.info.w) * params.disp.x;
        let p = pos + nrm * h;

        let ob = (base + k) * 16u;
        dst_v[ob] = p.x;
        dst_v[ob + 1u] = p.y;
        dst_v[ob + 2u] = p.z;
        dst_v[ob + 3u] = n2.x;
        dst_v[ob + 4u] = n2.y;
        dst_v[ob + 5u] = n2.z;
        dst_v[ob + 6u] = uv.x;
        dst_v[ob + 7u] = uv.y;
        dst_v[ob + 8u] = tb[0].x;
        dst_v[ob + 9u] = tb[0].y;
        dst_v[ob + 10u] = tb[0].z;
        dst_v[ob + 11u] = tan_w;
        dst_v[ob + 12u] = col.x;
        dst_v[ob + 13u] = col.y;
        dst_v[ob + 14u] = col.z;
        dst_v[ob + 15u] = alpha;
        dst_i[base + k] = base + k;
    }
}
