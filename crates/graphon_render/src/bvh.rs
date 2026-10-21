//! Плоский BVH над AABB-прокси сцены (фаза 5, замена линейного перебора
//! GI-фолбэка). Построение — median split по длиннейшей оси центроидов;
//! раскладка узлов зеркалит обход в shaders/gi_trace.wgsl.
//!
//! Лист вмещает до [`LEAF_SIZE`] примитивов, индексы хранит инлайн —
//! отдельный массив индексов не нужен. Узлы — пары `[f32; 4]`:
//! интерьер `[min, left], [max, right]`, лист `[min, -1], [max, count],
//! [id0..id3]`. Ссылки на детей и id — целые, упакова́нные во float
//! (значения < 2²⁴, f32 хранит их точно).

/// Максимум примитивов в листе.
pub const LEAF_SIZE: usize = 4;

/// AABB в мировых координатах.
#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Aabb {
    pub fn point(p: [f32; 3]) -> Self {
        Self { min: p, max: p }
    }

    pub fn grow(&mut self, other: &Aabb) {
        for a in 0..3 {
            self.min[a] = self.min[a].min(other.min[a]);
            self.max[a] = self.max[a].max(other.max[a]);
        }
    }
}

/// Построенное дерево: узлы парами vec4 (см. модульный док).
pub struct FlatBvh {
    pub nodes: Vec<[f32; 4]>,
}

impl FlatBvh {
    /// Число узлов (интерьер + лист).
    pub fn node_count(&self) -> usize {
        self.nodes.len() / 2
    }
}

/// Строит BVH над AABB. Пустой вход → дерево без узлов.
pub fn build(aabbs: &[Aabb]) -> FlatBvh {
    let mut nodes = Vec::new();
    if aabbs.is_empty() {
        return FlatBvh { nodes };
    }

    let centroids: Vec<[f32; 3]> = aabbs
        .iter()
        .map(|b| std::array::from_fn(|a| (b.min[a] + b.max[a]) * 0.5))
        .collect();
    let mut order: Vec<u32> = (0..aabbs.len() as u32).collect();

    // Median split: глубина ≤ log2(N / LEAF_SIZE) + пара уровней — для
    // 4096 примитивов это ~11, рекурсия безопасна.
    fn recurse(
        order: &mut [u32],
        centroids: &[[f32; 3]],
        aabbs: &[Aabb],
        nodes: &mut Vec<[f32; 4]>,
    ) -> u32 {
        let mut node_bounds = Aabb::point(centroids[order[0] as usize]);
        let mut c_min = centroids[order[0] as usize];
        let mut c_max = c_min;
        for &i in order.iter() {
            let i = i as usize;
            node_bounds.grow(&aabbs[i]);
            for a in 0..3 {
                c_min[a] = c_min[a].min(centroids[i][a]);
                c_max[a] = c_max[a].max(centroids[i][a]);
            }
        }

        if order.len() <= LEAF_SIZE {
            let idx = (nodes.len() / 2) as u32;
            let mut ids = [-1.0f32; 4];
            for (k, &i) in order.iter().enumerate() {
                ids[k] = i as f32;
            }
            nodes.push([
                node_bounds.min[0],
                node_bounds.min[1],
                node_bounds.min[2],
                -1.0,
            ]);
            nodes.push([
                node_bounds.max[0],
                node_bounds.max[1],
                node_bounds.max[2],
                order.len() as f32,
            ]);
            nodes.push(ids);
            // Паддинг: узел — всегда ровно 2 vec4, индексы в len/2 не плывут.
            nodes.push([0.0; 4]);
            return idx;
        }

        let axis = (0..3)
            .map(|a| (c_max[a] - c_min[a], a))
            .max_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(_, a)| a)
            .unwrap_or(0);
        let mid = order.len() / 2;
        order.select_nth_unstable_by(mid, |&x, &y| {
            centroids[x as usize][axis].total_cmp(&centroids[y as usize][axis])
        });

        let node = (nodes.len() / 2) as u32;
        nodes.push([
            node_bounds.min[0],
            node_bounds.min[1],
            node_bounds.min[2],
            0.0,
        ]);
        nodes.push([
            node_bounds.max[0],
            node_bounds.max[1],
            node_bounds.max[2],
            0.0,
        ]);
        let (left_part, right_part) = order.split_at_mut(mid);
        let left = recurse(left_part, centroids, aabbs, nodes);
        let right = recurse(right_part, centroids, aabbs, nodes);
        nodes[node as usize * 2][3] = left as f32;
        nodes[node as usize * 2 + 1][3] = right as f32;
        node
    }

    recurse(&mut order, &centroids, aabbs, &mut nodes);
    FlatBvh { nodes }
}

/// CPU-райкаст по плоскому BVH (эталон для тестов и отладки): возвращает
/// (id AABB, t) ближайшего пересечения луча с примитивами-коробками.
pub fn raycast(
    nodes: &[[f32; 4]],
    aabbs: &[Aabb],
    ro: [f32; 3],
    rd: [f32; 3],
) -> Option<(u32, f32)> {
    if nodes.is_empty() {
        return None;
    }
    let inv = rd.map(|d| {
        if d.abs() < 1e-9 {
            1e30 * d.signum()
        } else {
            1.0 / d
        }
    });
    let mut best: Option<(u32, f32)> = None;
    let mut stack = [0u32; 64];
    let mut sp = 1;
    while sp > 0 {
        sp -= 1;
        let n = stack[sp] as usize;
        let v0 = nodes[n * 2];
        let v1 = nodes[n * 2 + 1];
        if !slab_hit(v0, v1, ro, inv, best.map_or(f32::MAX, |(_, t)| t)) {
            continue;
        }
        if v0[3] < 0.0 {
            let count = v1[3] as usize;
            let ids = nodes[n * 2 + 2];
            for &id in &ids[..count] {
                let b = aabbs[id as usize];
                if let Some(t) = entry(&b, ro, inv) {
                    if best.is_none_or(|(_, bt)| t < bt) {
                        best = Some((id as u32, t));
                    }
                }
            }
            // Лист детей не имеет; паддинг-слот пропускается сам.
        } else {
            stack[sp] = v1[3] as u32;
            sp += 1;
            stack[sp] = v0[3] as u32;
            sp += 1;
        }
    }
    best
}

/// Slab-тест узла/коробки; попадание в [0, best].
fn slab_hit(v0: [f32; 4], v1: [f32; 4], ro: [f32; 3], inv: [f32; 3], best: f32) -> bool {
    entry_raw(v0, v1, ro, inv).is_some_and(|t| t <= best)
}

fn entry_raw(min: [f32; 4], max: [f32; 4], ro: [f32; 3], inv: [f32; 3]) -> Option<f32> {
    let mut t_min = 0.0f32;
    let mut t_max = f32::MAX;
    for a in 0..3 {
        let t0 = (min[a] - ro[a]) * inv[a];
        let t1 = (max[a] - ro[a]) * inv[a];
        t_min = t_min.max(t0.min(t1));
        t_max = t_max.min(t0.max(t1));
        if t_min > t_max {
            return None;
        }
    }
    Some(t_min)
}

fn entry(b: &Aabb, ro: [f32; 3], inv: [f32; 3]) -> Option<f32> {
    let min = [b.min[0], b.min[1], b.min[2], 0.0];
    let max = [b.max[0], b.max[1], b.max[2], 0.0];
    entry_raw(min, max, ro, inv)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Детерминированный LCG (зависимости не нужны).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 11
        }
        fn unit(&mut self) -> f32 {
            (self.next() % (1 << 20)) as f32 / (1 << 20) as f32
        }
    }

    #[test]
    fn empty_scene_builds_nothing() {
        let bvh = build(&[]);
        assert_eq!(bvh.node_count(), 0);
        assert!(raycast(&bvh.nodes, &[], [0.0; 3], [0.0, 0.0, 1.0]).is_none());
    }

    #[test]
    fn single_box_hit_and_miss() {
        let aabbs = [Aabb {
            min: [-1.0, -1.0, 2.0],
            max: [1.0, 1.0, 4.0],
        }];
        let bvh = build(&aabbs);
        // Лист занимает 2 пары vec4 (bounds+ids/паддинг).
        assert_eq!(bvh.node_count(), 2);
        let hit = raycast(&bvh.nodes, &aabbs, [0.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
        let (id, t) = hit.expect("луч вдоль +Z обязан попасть");
        assert_eq!(id, 0);
        assert!((t - 2.0).abs() < 1e-5, "t = {t}");
        assert!(raycast(&bvh.nodes, &aabbs, [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]).is_none());
    }

    /// Случайная сцена: BVH-райкаст совпадает с перебором по ближайшему id.
    #[test]
    fn random_scene_matches_brute_force() {
        let mut rng = Lcg(0xDEADBEEF);
        let mut aabbs = Vec::new();
        for _ in 0..500 {
            let c: [f32; 3] = [
                rng.unit() * 20.0 - 10.0,
                rng.unit() * 20.0 - 10.0,
                rng.unit() * 20.0 - 10.0,
            ];
            let s = 0.2 + rng.unit();
            aabbs.push(Aabb {
                min: [c[0] - s, c[1] - s, c[2] - s],
                max: [c[0] + s, c[1] + s, c[2] + s],
            });
        }
        let bvh = build(&aabbs);
        // Листья ≤ LEAF_SIZE ⇒ пар ≤ ~2N; глубина стека достаточна.
        assert!(bvh.nodes.len() <= 4 * aabbs.len() + 8);

        let brute = |ro: [f32; 3], rd: [f32; 3]| -> Option<(u32, f32)> {
            let inv = rd.map(|d| {
                if d.abs() < 1e-9 {
                    1e30 * d.signum()
                } else {
                    1.0 / d
                }
            });
            aabbs
                .iter()
                .enumerate()
                .filter_map(|(i, b)| entry(b, ro, inv).map(|t| (i as u32, t)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
        };

        for _ in 0..200 {
            let ro: [f32; 3] = [rng.unit() * 4.0 - 2.0; 3];
            let rd: [f32; 3] = [rng.unit() - 0.5, rng.unit() - 0.5, 1.0 - rng.unit() * 0.4];
            let expected = brute(ro, rd);
            let got = raycast(&bvh.nodes, &aabbs, ro, rd);
            assert_eq!(got.is_some(), expected.is_some());
            if let (Some((gi, gt)), Some((ei, et))) = (got, expected) {
                assert_eq!(gi, ei, "id ближайшего");
                assert!((gt - et).abs() < 1e-3, "t {gt} vs {et}");
            }
        }
    }

    /// Два запуска на одном входе дают байт-в-байт то же дерево.
    #[test]
    fn build_is_deterministic() {
        let mut rng = Lcg(42);
        let aabbs: Vec<Aabb> = (0..300)
            .map(|_| {
                let c: [f32; 3] = [rng.unit() * 10.0, rng.unit() * 10.0, rng.unit() * 10.0];
                let s = 0.3 + rng.unit();
                Aabb {
                    min: [c[0] - s, c[1] - s, c[2] - s],
                    max: [c[0] + s, c[1] + s, c[2] + s],
                }
            })
            .collect();
        let a = build(&aabbs);
        let b = build(&aabbs);
        assert_eq!(a.nodes, b.nodes);
    }

    /// 5000 примитивов: глубина стека CPU-версии (64) не переполняется.
    #[test]
    fn large_scene_raycasts() {
        let _rng = Lcg(7);
        let aabbs: Vec<Aabb> = (0..5000)
            .map(|i| {
                let x = (i % 70) as f32;
                let y = (i / 70 % 70) as f32;
                let z = (i / 4900) as f32;
                Aabb {
                    min: [x, y, z],
                    max: [x + 0.5, y + 0.5, z + 0.5],
                }
            })
            .collect();
        let bvh = build(&aabbs);
        let hit = raycast(&bvh.nodes, &aabbs, [35.2, 35.2, -10.0], [0.0, 0.0, 1.0]);
        assert!(hit.is_some(), "луч сквозь сетку обязан попасть");
    }
}
