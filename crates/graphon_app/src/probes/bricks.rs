//! Адаптивные брики APV (этап 3): планировщик под-сеток уточнения.
//! Модель «грубый слой + точные вставки»: вся сцена покрывается базовой
//! сеткой объёма; где геометрия плотная, поверх добавляются кирпичи с шагом
//! /2 (и /4 в ядрах) — каждый кирпич это прямоугольная под-сетка, т.е.
//! запись uniform-таблицы meta рантайма (сэмплинг этапа 2 не менялся).
//! Вставка на 1 пробу шире своего бокса (+1 к dims) — граничные пробы
//! совпадают с грубым слоем и дают зону кроссфейда между сетками.
//!
//! Чистый CPU без GPU — план покрыт юнит-тестами; пороги плотности —
//! константы (UI не отдаём, см. shortcut-долг этапа 3).

use crate::scene::SceneProbeVolume;

/// Сетка одного кирпича: прямоугольная равномерная решётка проб.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrickGrid {
    pub dims: [u32; 3],
    pub origin: [f32; 3],
    pub spacing: [f32; 3],
}

/// Ячейка базовой сетки плотная от ≥4 треугольников → вставка spacing/2.
pub const DENSE_CELL_TRIS: u32 = 4;
/// Ячейка с ≥24 треугольниками → дополнительная вставка spacing/4.
pub const VERY_DENSE_CELL_TRIS: u32 = 24;
/// Кап числа вставок (базовый слой не считается).
pub const MAX_BRICK_INSETS: usize = 64;

/// План бриков: [0] — базовая сетка объёма целиком, далее вставки
/// уточнения (порядок стабилен: уровень /2 по убыванию объёма, затем /4).
/// `adaptive == false` — только базовая сетка (плотность не считаем).
pub fn plan_bricks(
    tris: &[[glam::Vec3; 3]],
    volume: &SceneProbeVolume,
    adaptive: bool,
) -> Vec<BrickGrid> {
    let mut out = vec![base_grid(volume)];
    if !adaptive || tris.is_empty() {
        return out;
    }
    let (origin, spacing) = (out[0].origin, out[0].spacing);
    // Ячейки — зазоры между соседними пробами базовой сетки.
    let cells = [
        volume.resolution[0].saturating_sub(1).max(1) as usize,
        volume.resolution[1].saturating_sub(1).max(1) as usize,
        volume.resolution[2].saturating_sub(1).max(1) as usize,
    ];
    let mut count = vec![0u32; cells[0] * cells[1] * cells[2]];
    let mut mark_aabb = |min: glam::Vec3, max: glam::Vec3, by: u32, grid: &mut Vec<u32>| {
        // Кламп к сетке ячеек: треугольники за пределами объёма (другой
        // вольюм, далёкая статика) должны дать переполнение индекса.
        let lo = world_to_cell(min, origin, spacing);
        let hi = world_to_cell(max, origin, spacing);
        let hi = [
            hi[0].min(cells[0] - 1),
            hi[1].min(cells[1] - 1),
            hi[2].min(cells[2] - 1),
        ];
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    grid[x + y * cells[0] + z * cells[0] * cells[1]] += by;
                }
            }
        }
    };
    for tri in tris {
        let min = tri[0].min(tri[1]).min(tri[2]);
        let max = tri[0].max(tri[1]).max(tri[2]);
        mark_aabb(min, max, 1, &mut count);
    }
    let dense = |threshold: u32| -> Vec<bool> {
        count.iter().map(|&c| c >= threshold).collect()
    };
    // /2-вставки по плотным ячейкам, /4 — по очень плотным внутри них.
    let mut insets_l1 = merge_boxes(&dense(DENSE_CELL_TRIS), cells);
    let mut insets_l2 = merge_boxes(&dense(VERY_DENSE_CELL_TRIS), cells);
    sort_truncate(&mut insets_l1);
    sort_truncate(&mut insets_l2);
    for (lo, hi) in insets_l1 {
        out.push(refined_grid(origin, spacing, lo, hi, 2));
    }
    for (lo, hi) in insets_l2 {
        out.push(refined_grid(origin, spacing, lo, hi, 4));
    }
    out
}

/// Базовая сетка объёма (тот же маппинг, что в bake.rs: origin — угловая
/// проба, spacing = size/(res−1)).
fn base_grid(volume: &SceneProbeVolume) -> BrickGrid {
    let size = glam::Vec3::from_array(volume.size);
    let res = glam::Vec3::new(
        volume.resolution[0] as f32,
        volume.resolution[1] as f32,
        volume.resolution[2] as f32,
    );
    BrickGrid {
        dims: volume.resolution,
        origin: (glam::Vec3::from_array(volume.center) - size * 0.5).to_array(),
        spacing: (size / (res - glam::Vec3::ONE).max(glam::Vec3::ONE)).to_array(),
    }
}

/// Мировая позиция → индекс ячейки (кламп к сетке ячеек).
fn world_to_cell(p: glam::Vec3, origin: [f32; 3], spacing: [f32; 3]) -> [usize; 3] {
    let g = (p - glam::Vec3::from_array(origin))
        .max(glam::Vec3::ZERO)
        .to_array();
    let max_cell = |axis: usize| -> usize {
        let s = if spacing[axis] > 1e-6 { spacing[axis] } else { 1.0 };
        (g[axis] / s) as usize
    };
    // Кламп делает вызывающий код: он знает dims ячеек снаружи. Здесь —
    // без клампа, обрезка ниже.
    [max_cell(0), max_cell(1), max_cell(2)]
}

/// Жадная сборка непересекающихся прямоугольных боксов из маски плотных
/// ячеек: рост текущего бокса по x, затем y, затем z, пока все новые
/// ячейки плотные и не заняты. Не оптимален по числу боксов — прост и
/// детерминирован (порядок обхода фиксирован).
fn merge_boxes(mask: &[bool], cells: [usize; 3]) -> Vec<([usize; 3], [usize; 3])> {
    let mut visited = vec![false; mask.len()];
    let mut out = Vec::new();
    let idx = |p: [usize; 3]| p[0] + p[1] * cells[0] + p[2] * cells[0] * cells[1];
    for z in 0..cells[2] {
        for y in 0..cells[1] {
            for x in 0..cells[0] {
                let start = [x, y, z];
                if !mask[idx(start)] || visited[idx(start)] {
                    continue;
                }
                // Рост по x.
                let mut hi = start;
                while hi[0] + 1 < cells[0]
                    && mask[idx([hi[0] + 1, hi[1], hi[2]])]
                    && !visited[idx([hi[0] + 1, hi[1], hi[2]])]
                {
                    hi[0] += 1;
                }
                // Рост по y: вся полоса [start.x..=hi.x] должна быть свободна.
                while hi[1] + 1 < cells[1] && strip_free(mask, &visited, cells, start, hi, 1) {
                    hi[1] += 1;
                }
                // Рост по z: весь слой x×y должен быть свободен.
                while hi[2] + 1 < cells[2] && strip_free(mask, &visited, cells, start, hi, 2) {
                    hi[2] += 1;
                }
                for bz in start[2]..=hi[2] {
                    for by in start[1]..=hi[1] {
                        for bx in start[0]..=hi[0] {
                            visited[idx([bx, by, bz])] = true;
                        }
                    }
                }
                out.push((start, hi));
            }
        }
    }
    out
}

/// Проверка полосы/слоя для роста бокса по оси `axis`: все ячейки
/// [start..hi+1 по axis] в площади уже набранного бокса плотные и свободные.
fn strip_free(
    mask: &[bool],
    visited: &[bool],
    cells: [usize; 3],
    start: [usize; 3],
    hi: [usize; 3],
    axis: usize,
) -> bool {
    let next = {
        let mut h = hi;
        h[axis] += 1;
        h
    };
    let idx = |p: [usize; 3]| p[0] + p[1] * cells[0] + p[2] * cells[0] * cells[1];
    for z in start[2]..=next[2] {
        for y in start[1]..=next[1] {
            for x in start[0]..=next[0] {
                // Только новая полоса (по оси роста), площадь старая.
                if (axis == 0 && x <= hi[0])
                    || (axis == 1 && y <= hi[1])
                    || (axis == 2 && z <= hi[2])
                {
                    continue;
                }
                let i = idx([x, y, z]);
                if !mask[i] || visited[i] {
                    return false;
                }
            }
        }
    }
    true
}

/// Сортировка боксов по убыванию объёма (стабильный порядок плана).
fn sort_truncate(boxes: &mut Vec<([usize; 3], [usize; 3])>) {
    boxes.sort_by_key(|(lo, hi)| {
        let vol = (hi[0] - lo[0] + 1) * (hi[1] - lo[1] + 1) * (hi[2] - lo[2] + 1);
        std::cmp::Reverse(vol)
    });
    boxes.truncate(MAX_BRICK_INSETS);
}

/// Кирпич-вставка: бокс ячеек [lo..=hi] покрывает базовые узлы lo..=hi+1
/// (ячейка c лежит между узлами c и c+1) → сетка с шагом spacing/div,
/// dims = (число узлов − 1)·div + 1 = ((hi−lo)+1)·div + 1. Граничные пробы
/// совпадают с грубой сеткой → перекрытие 1 пробы и зона кроссфейда.
fn refined_grid(
    origin: [f32; 3],
    spacing: [f32; 3],
    lo: [usize; 3],
    hi: [usize; 3],
    div: u32,
) -> BrickGrid {
    let d = div as f32;
    let div = div as usize;
    let nodes = |axis: usize| (hi[axis] - lo[axis] + 1) * div + 1;
    BrickGrid {
        dims: [nodes(0) as u32, nodes(1) as u32, nodes(2) as u32],
        origin: [
            origin[0] + lo[0] as f32 * spacing[0],
            origin[1] + lo[1] as f32 * spacing[1],
            origin[2] + lo[2] as f32 * spacing[2],
        ],
        spacing: [spacing[0] / d, spacing[1] / d, spacing[2] / d],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume() -> SceneProbeVolume {
        SceneProbeVolume {
            center: [0.0, 1.0, 0.0],
            size: [20.0, 6.0, 20.0],
            resolution: [11, 4, 11],
        }
    }

    /// Кластер из n крошечных треугольников вокруг мировой точки.
    fn cluster(center: [f32; 3], n: usize) -> Vec<[glam::Vec3; 3]> {
        let c = glam::Vec3::from_array(center);
        let e = 0.02f32;
        (0..n)
            .map(|i| {
                let a = (i % 7) as f32 * 0.001;
                [
                    c + glam::Vec3::new(a, 0.0, 0.0),
                    c + glam::Vec3::new(e, a, 0.0),
                    c + glam::Vec3::new(0.0, e, a),
                ]
            })
            .collect()
    }

    #[test]
    fn empty_scene_yields_base_only() {
        let plan = plan_bricks(&[], &volume(), true);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].dims, volume().resolution);
    }

    #[test]
    fn dense_cluster_yields_half_spacing_inset() {
        let mut tris = cluster([0.0, 1.0, 0.0], DENSE_CELL_TRIS as usize + 2);
        // Разреженный фон: один треугольник далеко — ячейка не плотная.
        tris.extend(cluster([9.0, 1.0, 9.0], 1));
        let plan = plan_bricks(&tris, &volume(), true);
        assert_eq!(plan.len(), 2, "одна вставка уточнения: {plan:?}");
        let inset = plan[1];
        // Базовый spacing = size/(res−1) = [2,2,2] → вставка /2 = [1,1,1].
        assert_eq!(inset.spacing, [1.0, 1.0, 1.0]);
        assert!(inset.dims.iter().all(|&d| d >= 3));
        assert_eq!(inset.dims[0] % 2, 1, "dims = ячейки×2+1 (нечёт)");
        // Нечётный dims → граничные пробы совпадают с грубой сеткой.
        let base = plan[0];
        for axis in 0..3 {
            let rel = (inset.origin[axis] - base.origin[axis]) / inset.spacing[axis];
            assert_eq!(rel.fract(), 0.0, "origin вставки на грубой решётке");
        }
    }

    #[test]
    fn very_dense_core_adds_quarter_inset() {
        let mut tris = cluster([0.0, 1.0, 0.0], VERY_DENSE_CELL_TRIS as usize + 2);
        tris.extend(cluster([9.0, 1.0, 9.0], 1));
        let plan = plan_bricks(&tris, &volume(), true);
        assert_eq!(plan.len(), 3, "вставки /2 и /4: {plan:?}");
        assert_eq!(plan[1].spacing, [1.0, 1.0, 1.0]);
        assert_eq!(plan[2].spacing, [0.5, 0.5, 0.5]);
    }

    #[test]
    fn adjacent_clusters_merge_into_one_box() {
        // Две плотные ячейки рядом по x (spacing 2 м): центры соседних ячеек.
        let mut tris = cluster([-9.0, 1.0, -9.0], DENSE_CELL_TRIS as usize + 1);
        tris.extend(cluster([-7.0, 1.0, -9.0], DENSE_CELL_TRIS as usize + 1));
        let plan = plan_bricks(&tris, &volume(), true);
        assert_eq!(plan.len(), 2);
        assert!(plan[1].dims[0] >= 5, "бокс из 2 ячеек → ≥5 проб по x");
    }

    #[test]
    fn dense_field_respects_inset_cap() {
        // Разрозненные кластеры через ячейку (checkerboard) на широкой
        // сетке: merge не склеивает их, боксов > капа → усечение до
        // MAX_BRICK_INSETS с сортировкой по убыванию объёма.
        let wide = SceneProbeVolume {
            center: [0.0, 1.0, 0.0],
            size: [40.0, 6.0, 40.0],
            resolution: [21, 4, 21],
        };
        let mut tris = Vec::new();
        for z in 0..10 {
            for x in 0..10 {
                // Каждая вторая ячейка (spacing 2 м): центры через 4 м.
                tris.extend(cluster([
                    -20.0 + 2.0 + x as f32 * 4.0,
                    1.0,
                    -20.0 + 2.0 + z as f32 * 4.0,
                ], DENSE_CELL_TRIS as usize));
            }
        }
        let plan = plan_bricks(&tris, &wide, true);
        assert_eq!(plan.len(), 1 + MAX_BRICK_INSETS);
        let vol = |g: &BrickGrid| g.dims[0] as usize * g.dims[1] as usize * g.dims[2] as usize;
        for w in plan[1..].windows(2) {
            assert!(vol(&w[0]) >= vol(&w[1]), "вставки по убыванию объёма");
        }
    }

    #[test]
    fn inset_grid_covers_cell_box() {
        // Вставка надёжно покрывает свой бокс: крайние пробы внутри
        // [origin_base + lo·s, origin_base + (hi+1)·s].
        let tris = cluster([2.0, 1.0, -4.0], VERY_DENSE_CELL_TRIS as usize + 2);
        let plan = plan_bricks(&tris, &volume(), true);
        let inset = plan[1];
        let base = plan[0];
        for axis in 0..3 {
            let last = inset.origin[axis]
                + inset.spacing[axis] * (inset.dims[axis] as f32 - 1.0);
            let lo = (inset.origin[axis] - base.origin[axis]) / base.spacing[axis];
            let hi = (last - base.origin[axis]) / base.spacing[axis];
            assert!(hi > lo, "ось {axis}: вставка имеет протяжённость");
            assert_eq!(lo.fract(), 0.0);
            assert_eq!(hi.fract(), 0.0);
        }
    }
}
