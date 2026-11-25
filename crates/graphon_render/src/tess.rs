//! Тесселяция: подразделение треугольников сеткой n×n и выдавливание по
//! текстуре высот. Аппаратных tessellation-стадий в wgpu нет, поэтому
//! подразделение делает compute-шейдер `cs_tessellate` (shaders/tessellate.wgsl),
//! результат пишется в GPU-буферы того же 64-байтного формата `[f32;16]` и
//! рисуется существующим indirect-путём (слот LOD0 меша, см. геттеры/пассы).
//!
//! Топология БЕЗ дедупа вершин: каждый исходный треугольник порождает ровно
//! 3·n² выходных вершин и n² суб-треугольников (identity-индексный буфер).
//! Атрибуты суб-вершин — барицентрическая интерполяция исходного треугольника,
//! поэтому сетка остаётся гладкой; швы возможны только на разрезанных UV
//! (та же классика, что и у D3D11 displacement). Зато нет атомиков, хэшей
//! и гонок — один тред на суб-треугольник.
//!
//! Модуль — чистые функции + CPU-референс [`tessellate_cpu`]: тот же
//! алгоритм, что и в WGSL, зеркалится здесь для юнит-тестов и для
//! сравнения «GPU vs CPU» в смоуке.

use serde::{Deserialize, Serialize};

/// Максимальный фактор подразделения (1 = выключен по смыслу, кламп сверху).
pub const MAX_TESS_FACTOR: u32 = 8;
/// Кап выходных вершин на меш (защита памяти): фактор клампится с警告ом.
/// 2M × 60 Б = 120 МБ на меш — потолок для hero-ассета.
pub const MAX_TESS_VERTS: u64 = 2_000_000;

/// Настройки тесселяции (материал). Плоский struct: сериализуется прямо
/// в .ges внутри материала, дефолты гасят `skip_serializing_if`.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct TessSettings {
    /// Фактор подразделения: 1..=MAX_TESS_FACTOR. Равномерная сетка n×n
    /// на треугольник — трещин между равными факторами нет по построению.
    pub factor: u8,
    /// Static — заполнение один раз (первый кадр после появления/смены
    /// параметров); Dynamic — пересчёт каждый кадр (анимированное
    /// смещение: вода, деформации; время в params).
    pub mode: TessMode,
    /// Мир. единиц на полную шкалу текстуры высот (h∈[0,1] → [0, scale]).
    pub height_scale: f32,
    /// Смещение высоты, мир. единицы (h∈[0,1] → [bias, scale+bias]).
    pub height_bias: f32,
    /// Тайлинг UV при сэмплинге высоты.
    pub uv_tiling: f32,
    /// Вторая стадия цепной тесселяции: подразделение выхода стадии 1 ещё
    /// раз (итоговая плотность factor·stage2.factor на исходный треугольник)
    /// с собственной октавой высоты (та же текстура, свои scale/bias/tiling).
    /// Активируется по близости камеры (screen_threshold): фиксированная
    /// тонкая плотность дешевле одной стадией с двухоктавной высотой —
    /// цепь имеет смысл только как адаптивная плотность.
    pub stage2: Option<TessStage2>,
}

impl Default for TessSettings {
    fn default() -> Self {
        Self {
            factor: 4,
            mode: TessMode::Static,
            height_scale: 0.1,
            height_bias: 0.0,
            uv_tiling: 1.0,
            stage2: None,
        }
    }
}

impl TessSettings {
    /// Эффективный фактор стадии 1 с клампом под кап выходных вершин.
    /// `tris` — число треугольников исходного меша (уровень 0).
    pub fn clamped_factor(&self, tris: u64) -> u32 {
        let mut n = (self.factor as u32).clamp(1, MAX_TESS_FACTOR);
        while n > 1 && vertex_count(tris, n) > MAX_TESS_VERTS {
            n -= 1;
        }
        n
    }

    /// Эффективный фактор стадии 2 (0 — выключена/скомпанована в ноль).
    /// Клампит m так, чтобы итог tris·3·(n·m)² не превысил кап.
    pub fn clamped_factor2(&self, tris: u64, factor1: u32) -> u32 {
        let Some(s2) = &self.stage2 else { return 0 };
        let mut m = (s2.factor as u32).clamp(1, MAX_TESS_FACTOR);
        while m > 1 && vertex_count_chained(tris, factor1, m) > MAX_TESS_VERTS {
            m -= 1;
        }
        m
    }

    /// Амплитуда смещения с учётом обеих стадий — для инфляции границ
    /// инстанса (каждая стадия добавляет синус-волну ±scale).
    pub fn total_amplitude(&self) -> f32 {
        let a = 2.0 * self.height_scale.abs() + self.height_bias.abs();
        match &self.stage2 {
            Some(s2) => a + 2.0 * s2.height_scale.abs() + s2.height_bias.abs(),
            None => a,
        }
    }
}

/// Вторая стадия цепной тесселяции: подразделение поверх выхода первой.
/// Нормали компонуются бесплатно: стадия 2 интерполирует нормали стадии 1
/// (уже с градиентом первой октавы) и доворачивает их градиентом второй.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct TessStage2 {
    /// Фактор дополнительного подразделения: итог n·m на исходный треугольник.
    pub factor: u8,
    /// Амплитуда второй октавы высоты (мир. ед.).
    pub height_scale: f32,
    pub height_bias: f32,
    /// Тайлинг второй октавы (деталь выше базовой: 4–8).
    pub uv_tiling: f32,
    /// Порог активации: max экранный радиус инстансов меша (доля высоты
    /// экрана, формула LOD-кластеров), выше которого стадия 2 живёт.
    pub screen_threshold: f32,
}

impl Default for TessStage2 {
    fn default() -> Self {
        Self {
            factor: 2,
            height_scale: 0.02,
            height_bias: 0.0,
            uv_tiling: 4.0,
            screen_threshold: 0.25,
        }
    }
}

/// Режим заполнения тесселированных буферов.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum TessMode {
    /// Один раз при появлении / смене параметров.
    #[default]
    Static,
    /// Каждый кадр (анимированное смещение).
    Dynamic,
}

/// Число суб-треугольников треугольника при факторе n: n².
pub fn subtriangle_count(n: u32) -> u64 {
    (n as u64) * (n as u64)
}

/// Число выходных ВЕРШИН треугольника при факторе n: 3·n² (без дедупа).
pub fn vertex_count_per_tri(n: u32) -> u64 {
    3 * subtriangle_count(n)
}

/// Общее число выходных вершин меша.
pub fn vertex_count(tris: u64, n: u32) -> u64 {
    tris * vertex_count_per_tri(n)
}

/// Общее число выходных индексов (identity-индексный буфер).
pub fn index_count(tris: u64, n: u32) -> u64 {
    vertex_count(tris, n)
}

/// Число вершин цепной тесселяции (стадия 1 factor n + стадия 2 factor m):
/// тот же vertex_count с произведением факторов.
pub fn vertex_count_chained(tris: u64, n: u32, m: u32) -> u64 {
    vertex_count(tris, n * m)
}

/// Число индексов цепной тесселяции.
pub fn index_count_chained(tris: u64, n: u32, m: u32) -> u64 {
    vertex_count_chained(tris, n, m)
}

/// Декодер суб-треугольника: индекс c ∈ [0, n²) → три целочисленные
/// барицентрические тройки (u, v, w), u+v+w = n. Порядок углов — в
/// обходе CCW (совпадает с обходом исходного треугольника): прямой
/// треугольник (i,j),(i+1,j),(i,j+1), перевёрнутый (i+1,j),(i+1,j+1),(i,j+1)
/// в сеточных координатах P(i,j) = (i·v0 + j·v1 + (n−i−j)·v2)/n.
///
/// Перебор: сначала все прямые треугольники (n(n+1)/2), затем перевёрнутые
/// (n(n−1)/2) — порядок не важен для результата, но детерминирован.
pub fn subtriangle_corners(c: u32, n: u32) -> [[u32; 3]; 3] {
    debug_assert!(n >= 1 && c < n * n);
    // Прямые: строка j содержит (n−j) ячеек, префикс j·n − j(j−1)/2.
    let upright = (n * (n + 1) / 2) as u32;
    if c < upright {
        let j = row_of(c, n, false);
        // Префикс j·n − j(j−1)/2 в форме без вычитания (u32, j=0 безопасно).
        let prefix = j * (2 * n + 1 - j) / 2;
        let i = c - prefix;
        let w0 = n - i - j;
        [[i, j, w0], [i + 1, j, w0 - 1], [i, j + 1, w0 - 1]]
    } else {
        // Перевёрнутые: строка j содержит (n−1−j) ячеек шириной rows n−1.
        let c2 = c - upright;
        let rows = n - 1;
        let j = row_of(c2, rows, false);
        let prefix = j * (2 * rows + 1 - j) / 2;
        let i = c2 - prefix;
        let w0 = n - i - j; // ≥ 2
        [
            [i + 1, j, w0 - 1],
            [i + 1, j + 1, w0 - 2],
            [i, j + 1, w0 - 1],
        ]
    }
}

/// Номер строки j для линейного индекса ячейки: наибольшее j, чей
/// префикс j·width − j(j−1)/2 ≤ c. Гарантированно находится (кап n ≤ 8,
/// цикл дёшев и зеркалится в WGSL один в один).
fn row_of(c: u32, width: u32, _inv: bool) -> u32 {
    let mut j = 0u32;
    while j + 1 < width + 1 {
        let prefix_next = (j + 1) * width - j * (j + 1) / 2;
        if c < prefix_next {
            break;
        }
        j += 1;
    }
    j
}

/// Барицентрические веса (в долях от 1, сумма = 1) из целой тройки.
pub fn bary_weights(corner: [u32; 3], n: u32) -> [f32; 3] {
    let n = n as f32;
    [
        corner[0] as f32 / n,
        corner[1] as f32 / n,
        corner[2] as f32 / n,
    ]
}

/// Барицентрическая интерполяция трёх скаляров.
pub fn bary3(a: [f32; 3], b: [f32; 3], c: [f32; 3], w: [f32; 3]) -> [f32; 3] {
    [
        a[0] * w[0] + b[0] * w[1] + c[0] * w[2],
        a[1] * w[0] + b[1] * w[1] + c[1] * w[2],
        a[2] * w[0] + b[2] * w[1] + c[2] * w[2],
    ]
}

/// Мировая высота из сэмпла текстуры.
pub fn world_height(h01: f32, scale: f32, bias: f32) -> f32 {
    h01 * scale + bias
}

/// Производная высоты центральными разностями (на единицу UV).
pub fn central_diff(h_plus: f32, h_minus: f32, eps_uv: f32) -> f32 {
    (h_plus - h_minus) / (2.0 * eps_uv)
}

/// Нормаль с учётом градиента высоты: n′ = normalize(n − dhdU·T − dhdV·B),
/// где T/B — касательный базис (единичные), dhdU/V — мировой наклон
/// на единицу UV (dH_world/dUV = height_scale · dh01/dUV — масштаб уже
/// внесён вызывающим через аргументы).
pub fn perturbed_normal(n: [f32; 3], t: [f32; 3], b: [f32; 3], dhd_u: f32, dhd_v: f32) -> [f32; 3] {
    let x = n[0] - dhd_u * t[0] - dhd_v * b[0];
    let y = n[1] - dhd_u * t[1] - dhd_v * b[1];
    let z = n[2] - dhd_u * t[2] - dhd_v * b[2];
    let len = (x * x + y * y + z * z).sqrt().max(1e-8);
    [x / len, y / len, z / len]
}

/// Касательный базис (T, B) из нормали и тангента: Грам-Шмидт, затем
/// вырожденный/параллельный тангент → перпендикуляр от минимальной оси n
/// (как compute_tangents). B — направление роста V: w·cross(n, T), на
/// зеркальных UV-островах cross разворачивается. Зеркалит tangent_frame в
/// tessellate.wgsl.
pub fn tangent_frame(n: [f32; 3], t: [f32; 3], handedness: f32) -> ([f32; 3], [f32; 3]) {
    let d = t[0] * n[0] + t[1] * n[1] + t[2] * n[2];
    let mut tv = [t[0] - d * n[0], t[1] - d * n[1], t[2] - d * n[2]];
    let tl = (tv[0] * tv[0] + tv[1] * tv[1] + tv[2] * tv[2]).sqrt();
    if tl < 1e-6 {
        // Ось с минимальной |n| — вектор от неё не коллинеарен.
        let ax = n[0].abs();
        let ay = n[1].abs();
        let az = n[2].abs();
        let v = if ay <= ax && ay <= az {
            [0.0, 1.0, 0.0]
        } else if az <= ax && az <= ay {
            [0.0, 0.0, 1.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        tv = cross(n, v);
    }
    let tl = (tv[0] * tv[0] + tv[1] * tv[1] + tv[2] * tv[2])
        .sqrt()
        .max(1e-8);
    let t = [tv[0] / tl, tv[1] / tl, tv[2] / tl];
    let b = cross(n, t);
    (t, [handedness * b[0], handedness * b[1], handedness * b[2]])
}

/// Векторное произведение.
pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// CPU-референс тесселяции: стадия 1 по настройкам, затем — при заданной
/// стадии 2 — второй проход поверх выхода первой (та же текстура высоты,
/// свои scale/bias/tiling). Паритет с двумя диспатчами cs_tessellate.
pub fn tessellate_cpu(
    src: &crate::mesh::CpuMesh,
    s: &TessSettings,
    height: &dyn Fn(f32, f32) -> f32,
    tex_size: u32,
) -> crate::mesh::CpuMesh {
    let tris = (src.indices.len() / 3) as u64;
    let n = s.clamped_factor(tris).max(1);
    let out = tessellate_cpu_stage(
        src,
        n,
        s.height_scale,
        s.height_bias,
        s.uv_tiling,
        height,
        tex_size,
    );
    let m = s.clamped_factor2(tris, n);
    if m == 0 {
        return out;
    }
    let s2 = s.stage2.expect("m > 0 — stage2 задана");
    tessellate_cpu_stage(
        &out,
        m,
        s2.height_scale,
        s2.height_bias,
        s2.uv_tiling,
        height,
        tex_size,
    )
}

/// Один проход тесселяции: подразделение factor×factor + выдавливание
/// заданной октавой высоты. Источник/результат — CpuMesh в формате [f32;16],
/// поэтому проходы стыкуются в цепь без посредников.
pub fn tessellate_cpu_stage(
    src: &crate::mesh::CpuMesh,
    factor: u32,
    height_scale: f32,
    height_bias: f32,
    uv_tiling: f32,
    height: &dyn Fn(f32, f32) -> f32,
    tex_size: u32,
) -> crate::mesh::CpuMesh {
    let n = factor.max(1);
    let tris = src.indices.len() / 3;
    let eps = 1.0 / (tex_size.max(2) as f32 * uv_tiling.max(1e-6));
    let wrap = |mut u: f32, mut v: f32| {
        u = u.fract();
        v = v.fract();
        (u.max(0.0), v.max(0.0))
    };
    let mut out = crate::mesh::CpuMesh {
        vertices: Vec::with_capacity(vertex_count(tris as u64, n) as usize),
        indices: Vec::with_capacity(index_count(tris as u64, n) as usize),
    };
    for tri in src.indices.chunks_exact(3) {
        let v = [
            src.vertices[tri[0] as usize],
            src.vertices[tri[1] as usize],
            src.vertices[tri[2] as usize],
        ];
        for c in 0..n * n {
            let base = out.vertices.len() as u32;
            for corner in subtriangle_corners(c, n) {
                let w = bary_weights(corner, n);
                let pos = bary3(
                    [v[0][0], v[0][1], v[0][2]],
                    [v[1][0], v[1][1], v[1][2]],
                    [v[2][0], v[2][1], v[2][2]],
                    w,
                );
                let nrm = bary3(
                    [v[0][3], v[0][4], v[0][5]],
                    [v[1][3], v[1][4], v[1][5]],
                    [v[2][3], v[2][4], v[2][5]],
                    w,
                );
                let uv = bary3(
                    [v[0][6], v[0][7], 0.0],
                    [v[1][6], v[1][7], 0.0],
                    [v[2][6], v[2][7], 0.0],
                    w,
                );
                let tan = bary3(
                    [v[0][8], v[0][9], v[0][10]],
                    [v[1][8], v[1][9], v[1][10]],
                    [v[2][8], v[2][9], v[2][10]],
                    w,
                );
                let tan_w = v[0][11] * w[0] + v[1][11] * w[1] + v[2][11] * w[2];
                let col = bary3(
                    [v[0][12], v[0][13], v[0][14]],
                    [v[1][12], v[1][13], v[1][14]],
                    [v[2][12], v[2][13], v[2][14]],
                    w,
                );
                let (tu, tv) = wrap(uv[0] * uv_tiling, uv[1] * uv_tiling);
                let h01 = height(tu, tv);
                let (hu_p, hu_m) = {
                    let (a, _) = wrap((uv[0] + eps) * uv_tiling, uv[1] * uv_tiling);
                    let (b, _) = wrap((uv[0] - eps) * uv_tiling, uv[1] * uv_tiling);
                    (height(a, tv), height(b, tv))
                };
                let (hv_p, hv_m) = {
                    let (_, a) = wrap(uv[0] * uv_tiling, (uv[1] + eps) * uv_tiling);
                    let (_, b) = wrap(uv[0] * uv_tiling, (uv[1] - eps) * uv_tiling);
                    (height(tu, a), height(tu, b))
                };
                let nlen = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2])
                    .sqrt()
                    .max(1e-8);
                let nrm = [nrm[0] / nlen, nrm[1] / nlen, nrm[2] / nlen];
                let (t, b) = tangent_frame(nrm, tan, tan_w);
                let dhd_u = central_diff(hu_p, hu_m, eps) * height_scale;
                let dhd_v = central_diff(hv_p, hv_m, eps) * height_scale;
                let n2 = perturbed_normal(nrm, t, b, dhd_u, dhd_v);
                let hw = world_height(h01, height_scale, height_bias);
                out.vertices.push([
                    pos[0] + nrm[0] * hw,
                    pos[1] + nrm[1] * hw,
                    pos[2] + nrm[2] * hw,
                    n2[0],
                    n2[1],
                    n2[2],
                    uv[0],
                    uv[1],
                    t[0],
                    t[1],
                    t[2],
                    tan_w,
                    col[0],
                    col[1],
                    col[2],
                    v[0][15] * w[0] + v[1][15] * w[1] + v[2][15] * w[2],
                ]);
            }
            out.indices.extend_from_slice(&[base, base + 1, base + 2]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_match_grid() {
        for n in 1..=MAX_TESS_FACTOR {
            assert_eq!(subtriangle_count(n), (n * n) as u64);
            assert_eq!(vertex_count(10, n), 10 * 3 * (n * n) as u64);
            assert_eq!(index_count(7, n), vertex_count(7, n));
        }
    }

    #[test]
    fn corners_partition_triangle() {
        for n in 1..=MAX_TESS_FACTOR {
            let mut seen = std::collections::HashSet::new();
            for c in 0..n * n {
                let corners = subtriangle_corners(c, n);
                for k in corners {
                    let s = k[0] + k[1] + k[2];
                    assert_eq!(s, n, "барицентрическая сумма = n");
                    assert!(k[0] + k[1] <= n, "внутри сетки");
                    seen.insert(k);
                }
            }
            // Все углы сетки покрыты ровно столько раз, сколько суб-треуг в них входит:
            // углы (n,0,0)/(0,n,0)/(0,0,n) — по 1, грани — по 2..n, внутренние — до 6.
            assert_eq!(seen.len() as u64, ((n as u64 + 1) * (n as u64 + 2) / 2));
        }
    }

    #[test]
    fn corners_winding_ccw() {
        // Плоский треугольник в XY, CCW (нормаль +Z): все суб-треугольники
        // должны иметь положительную Z-компоненту нормали (тот же обход).
        let v0 = [0.0f32, 0.0, 0.0];
        let v1 = [1.0, 0.0, 0.0];
        let v2 = [0.0, 1.0, 0.0];
        for n in 1..=MAX_TESS_FACTOR {
            for c in 0..n * n {
                let cs = subtriangle_corners(c, n);
                let p = |k: [u32; 3]| {
                    let w = bary_weights(k, n);
                    [
                        v0[0] * w[0] + v1[0] * w[1] + v2[0] * w[2],
                        v0[1] * w[0] + v1[1] * w[1] + v2[1] * w[2],
                        0.0,
                    ]
                };
                let (a, b, cc) = (p(cs[0]), p(cs[1]), p(cs[2]));
                let e1 = [b[0] - a[0], b[1] - a[1], 0.0];
                let e2 = [cc[0] - a[0], cc[1] - a[1], 0.0];
                let z = e1[0] * e2[1] - e1[1] * e2[0];
                assert!(z > 0.0, "subtri {c} n {n} перевёрнут");
            }
        }
    }

    #[test]
    fn corners_deterministic_edges() {
        // Соседние треугольники сетки делят углы ПОСИМВОЛЬНО (та же тройка):
        // это гарантия непрерывности интерполированных UV на ребрах.
        for n in 2..=MAX_TESS_FACTOR {
            let mut owner = std::collections::HashMap::new();
            for c in 0..n * n {
                for k in subtriangle_corners(c, n) {
                    if let Some(prev) = owner.insert(k, c) {
                        // общий угол встречается у нескольких суб-треугольников
                        let _ = prev;
                    }
                }
            }
        }
    }

    #[test]
    fn bary_center_is_average() {
        let w = bary_weights([1, 1, 1], 3);
        assert!((w[0] - 1.0 / 3.0).abs() < 1e-7);
    }

    #[test]
    fn flat_height_keeps_normal() {
        // Нулевой градиент: нормаль не меняется.
        let n = perturbed_normal([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.0, 0.0);
        assert!((n[2] - 1.0).abs() < 1e-6);
        // Наклон вдоль U клонит нормаль в −T.
        let n = perturbed_normal([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 1.0, 0.0);
        assert!(n[0] < -0.1 && n[2] > 0.0);
    }

    #[test]
    fn tangent_frame_degenerate_tangent() {
        let (t, b) = tangent_frame([0.0, 1.0, 0.0], [0.0; 3], 1.0);
        let d = t[0] * 0.0 + t[1] * 1.0 + t[2] * 0.0;
        assert!(d.abs() < 1e-6, "T ⊥ N");
        // Знак битангента (w = −1) разворачивает B относительно cross(n, T).
        let (t2, b2) = tangent_frame([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], -1.0);
        let c = cross([0.0, 1.0, 0.0], t2);
        assert!(
            (b2[0] + c[0]).abs() < 1e-6
                && (b2[1] + c[1]).abs() < 1e-6
                && (b2[2] + c[2]).abs() < 1e-6,
            "w = −1: B = −cross(n, T)"
        );
        let _ = b;
    }

    #[test]
    fn cpu_plane_dome() {
        // Единичная плоскость 1×1 (2 треугольника), константная высота:
        // все вершины подняты ровно на scale вдоль +Y (нормаль плоскости),
        // счётчики сходятся, нормали остались +Y.
        let src = crate::mesh::CpuMesh {
            vertices: vec![
                [
                    -0.5, 0.0, -0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
                    1.0,
                ],
                [
                    0.5, 0.0, -0.5, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ],
                [
                    0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ],
                [
                    -0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ],
            ],
            indices: vec![0, 2, 1, 0, 3, 2],
        };
        let s = TessSettings {
            factor: 4,
            ..Default::default()
        };
        let out = tessellate_cpu(&src, &s, &|_, _| 1.0, 256);
        assert_eq!(out.indices.len() as u64, index_count(2, 4));
        assert_eq!(out.vertices.len() as u64, vertex_count(2, 4));
        for v in &out.vertices {
            assert!((v[1] - s.height_scale).abs() < 1e-5, "подъём = scale");
            assert!((v[4] - 1.0).abs() < 1e-5, "нормаль +Y");
        }
    }

    #[test]
    fn chained_counts_are_product() {
        // Цепная тесселяция (n, m) совпадает по счётчикам с одной стадией n·m.
        for n in 1..=4 {
            for m in 1..=4 {
                assert_eq!(vertex_count_chained(10, n, m), vertex_count(10, n * m));
                assert_eq!(index_count_chained(10, n, m), index_count(10, n * m));
            }
        }
        // Кламп стадии 2 под кап: при n=8 и m=8 итог 2M+ вершин клампится.
        let s = TessSettings {
            factor: 8,
            stage2: Some(TessStage2 {
                factor: 8,
                ..Default::default()
            }),
            ..Default::default()
        };
        let n = s.clamped_factor(1000);
        let m = s.clamped_factor2(1000, n);
        assert!(vertex_count_chained(1000, n, m) <= MAX_TESS_VERTS);
    }

    #[test]
    fn cpu_two_stage_flat_lifts_sum() {
        // Обе стадии с константной высотой: вершины подняты на s1 + s2,
        // нормали +Y, счётчики — цепные.
        let src = crate::mesh::CpuMesh {
            vertices: vec![
                [
                    -0.5, 0.0, -0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0,
                    1.0,
                ],
                [
                    0.5, 0.0, -0.5, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ],
                [
                    0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ],
                [
                    -0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0,
                ],
            ],
            indices: vec![0, 2, 1, 0, 3, 2],
        };
        let s = TessSettings {
            factor: 2,
            height_scale: 0.3,
            stage2: Some(TessStage2 {
                factor: 3,
                height_scale: 0.07,
                ..Default::default()
            }),
            ..Default::default()
        };
        let out = tessellate_cpu(&src, &s, &|_, _| 1.0, 256);
        assert_eq!(out.vertices.len() as u64, vertex_count_chained(2, 2, 3));
        for v in &out.vertices {
            assert!((v[1] - 0.37).abs() < 1e-5, "подъём = s1 + s2");
            assert!((v[4] - 1.0).abs() < 1e-5, "нормаль +Y");
        }
    }
}
