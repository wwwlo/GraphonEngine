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

mod segment_groups;

/// AABB в мировых координатах.
use graphon_runtime_config::Key as RuntimeKey;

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

/// Process-scoped experimental settings, shared by the CPU packer and all
/// shaders importing the analytical proxy ABI. Disabled unless opted in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProxyBvhOptions {
    pub(crate) near_first: bool,
    pub(crate) sah: bool,
    pub(crate) threaded: bool,
    pub(crate) vector_box: bool,
    pub(crate) segment_masks: bool,
    /// Zero/4 retains the original four-lane leaf certificates.
    pub(crate) segment_group: u8,
}

impl ProxyBvhOptions {
    pub fn runtime() -> Self {
        static OPTIONS: std::sync::OnceLock<ProxyBvhOptions> = std::sync::OnceLock::new();
        *OPTIONS.get_or_init(|| {
            let options = Self {
                near_first: RuntimeKey::ProxyNearFirst.enabled(),
                sah: RuntimeKey::ProxySah.enabled(),
                threaded: RuntimeKey::ProxyThreaded.enabled(),
                vector_box: RuntimeKey::ProxyVectorBox.enabled(),
                segment_masks: RuntimeKey::ProxySegmentMasks.enabled(),
                segment_group: match RuntimeKey::ProxySegmentGroup.text().as_ref() {
                    "16" => 16,
                    "32" => 32,
                    _ => 0,
                },
            };
            assert!(
                !options.threaded || !options.near_first,
                "threaded proxy BVH preserves left-first order and cannot use near-first"
            );
            options
        })
    }

    /// Legacy shaders can share a packed arena with Hybrid. They must retain
    /// their original floating-point intersection semantics, not its mask.
    pub(crate) fn without_segment_masks(self) -> Self {
        Self {
            segment_masks: false,
            ..self
        }
    }

    fn grouped_width(self) -> Option<usize> {
        (self.segment_masks
            && !self.sah
            && !self.threaded
            && matches!(self.segment_group, 16 | 32))
        .then_some(usize::from(self.segment_group))
    }

    fn leaf_masks(self) -> bool {
        self.segment_masks && !self.sah && !matches!(self.segment_group, 16 | 32)
    }

    pub(crate) fn specialize(self, source: &str) -> std::borrow::Cow<'_, str> {
        use std::borrow::Cow;
        let mut source = Cow::Borrowed(source);
        if self.near_first {
            source = Cow::Owned(source.replace(
                "const PROXY_NEAR_FIRST: bool = false;",
                "const PROXY_NEAR_FIRST: bool = true;",
            ));
        }
        if self.sah {
            source = Cow::Owned(source.replace(
                "const PROXY_MEDIAN_RANKS: bool = false;",
                "const PROXY_MEDIAN_RANKS: bool = true;",
            ));
        }
        if self.threaded {
            source = Cow::Owned(source.replace(
                "const PROXY_THREADED: bool = false;",
                "const PROXY_THREADED: bool = true;",
            ));
        }
        if self.vector_box {
            source = Cow::Owned(source.replace(
                "const PROXY_VECTOR_BOX: bool = false;",
                "const PROXY_VECTOR_BOX: bool = true;",
            ));
        }
        if self.leaf_masks() || self.grouped_width().is_some() {
            source = Cow::Owned(source.replace(
                "const PROXY_SEGMENT_MASKS: bool = false;",
                "const PROXY_SEGMENT_MASKS: bool = true;",
            ));
        }
        if self.grouped_width().is_some() {
            source = Cow::Owned(source.replace(
                "const PROXY_SEGMENT_GROUPS: bool = false;",
                "const PROXY_SEGMENT_GROUPS: bool = true;",
            ));
        }
        source
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ProxyBvhStats {
    pub(crate) nodes: u32,
    pub(crate) leaves: u32,
    pub(crate) max_depth: u32,
}

/// Built tree: interior two vec4 slots, leaf four. The legacy header count
/// remains the end of the node index space, including inactive padding.
pub struct FlatBvh {
    pub nodes: Vec<[f32; 4]>,
    pub(crate) stats: ProxyBvhStats,
}

impl FlatBvh {
    pub fn node_count(&self) -> usize {
        self.nodes.len() / 2
    }
}

pub fn build(aabbs: &[Aabb]) -> FlatBvh {
    build_proxy(aabbs, ProxyBvhOptions::default())
}

pub(crate) fn build_proxy(aabbs: &[Aabb], options: ProxyBvhOptions) -> FlatBvh {
    build_proxy_inner(aabbs, options, 0)
}

/// Only the scene packer/repacker may certify the analytic-sphere AABB
/// prefix: each bound was calculated from the exact GPU (center, radius).
pub(crate) fn build_proxy_with_sphere_prefix(
    aabbs: &[Aabb],
    options: ProxyBvhOptions,
    sphere_count: usize,
) -> FlatBvh {
    debug_assert!(sphere_count <= aabbs.len());
    build_proxy_inner(aabbs, options, sphere_count)
}

fn build_proxy_inner(aabbs: &[Aabb], options: ProxyBvhOptions, sphere_count: usize) -> FlatBvh {
    let mut tree = FlatBvh {
        nodes: Vec::new(),
        stats: ProxyBvhStats::default(),
    };
    if aabbs.is_empty() {
        return tree;
    }

    let centroids: Vec<[f32; 3]> = aabbs
        .iter()
        .map(|b| std::array::from_fn(|a| (b.min[a] + b.max[a]) * 0.5))
        .collect();
    let mut order: Vec<u32> = (0..aabbs.len() as u32).collect();
    let median_ranks = if options.sah {
        // Preserve the shipping median DFS winner at exactly equal t even
        // when SAH moves the tied primitives to different leaves. Only
        // reproduce the median permutation, not a second packed tree.
        let mut median = order.clone();
        median_order(&mut median, &centroids);
        let mut ranks = vec![0; order.len()];
        for (rank, id) in median.into_iter().enumerate() {
            ranks[id as usize] = rank as u32;
        }
        ranks
    } else {
        Vec::new()
    };

    let mut builder = Builder {
        tree: &mut tree,
        aabbs,
        centroids: &centroids,
        median_ranks: &median_ranks,
        options,
    };
    builder.node(&mut order, 0);
    if let Some(width) = options.grouped_width() {
        segment_groups::append(&mut tree.nodes, aabbs, width, sphere_count);
    }
    if options.threaded {
        assert!(
            tree.node_count() <= 1 << 24,
            "threaded proxy escape indices must be exact in f32"
        );
    }
    tree
}

fn center_bounds(order: &[u32], centroids: &[[f32; 3]]) -> Aabb {
    let mut bounds = Aabb::point(centroids[order[0] as usize]);
    for &id in order {
        bounds.grow(&Aabb::point(centroids[id as usize]));
    }
    bounds
}

fn median_partition(order: &mut [u32], centroids: &[[f32; 3]], bounds: Aabb) -> (usize, usize) {
    // Match the existing longest-axis tie order and unstable median partition.
    let axis = (0..3)
        .map(|a| (bounds.max[a] - bounds.min[a], a))
        .max_by(|x, y| x.0.total_cmp(&y.0))
        .map(|(_, a)| a)
        .unwrap_or(0);
    let mid = order.len() / 2;
    order.select_nth_unstable_by(mid, |&x, &y| {
        centroids[x as usize][axis].total_cmp(&centroids[y as usize][axis])
    });
    (axis, mid)
}

fn median_order(order: &mut [u32], centroids: &[[f32; 3]]) {
    if order.len() <= LEAF_SIZE {
        return;
    }
    let bounds = center_bounds(order, centroids);
    let (_, mid) = median_partition(order, centroids, bounds);
    let (left, right) = order.split_at_mut(mid);
    median_order(left, centroids);
    median_order(right, centroids);
}

/// Inclusive 4-bit endpoints per axis relative to this leaf. A negative numeric
/// integer (not a bitcast) makes old zero padding and nonnegative SAH ranks
/// unambiguously fail open. Every integer through 2^24 is exact in f32.
fn segment_certificate(leaf: Aabb, primitive: Aabb) -> f32 {
    let mut bits = 0u32;
    for axis in 0..3 {
        let [a, b, lo, hi] = [
            leaf.min[axis],
            leaf.max[axis],
            primitive.min[axis],
            primitive.max[axis],
        ]
        .map(f64::from);
        if ![a, b, lo, hi].iter().all(|v| v.is_finite()) || !(a <= lo && lo <= hi && hi <= b) {
            return 0.0;
        }
        let (low, high) = if b > a {
            // Round outward even when the ratio is one f64 ulp from a bin edge.
            let scale = 15.0 / (b - a);
            let low = (((lo - a) * scale - 1e-10).floor().clamp(0.0, 15.0)) as u32;
            let high = (((hi - a) * scale + 1e-10).ceil().clamp(0.0, 15.0)) as u32;
            (low, high)
        } else {
            (0, 15)
        };
        bits |= (low | high << 4) << (axis * 8);
    }
    -((bits + 1) as f32)
}

struct Builder<'a> {
    tree: &'a mut FlatBvh,
    aabbs: &'a [Aabb],
    centroids: &'a [[f32; 3]],
    median_ranks: &'a [u32],
    options: ProxyBvhOptions,
}

impl Builder<'_> {
    fn node(&mut self, order: &mut [u32], depth: u32) -> u32 {
        self.tree.stats.nodes += 1;
        self.tree.stats.max_depth = self.tree.stats.max_depth.max(depth);
        let mut bounds = Aabb::point(self.centroids[order[0] as usize]);
        let mut centers = bounds;
        for &id in order.iter() {
            bounds.grow(&self.aabbs[id as usize]);
            centers.grow(&Aabb::point(self.centroids[id as usize]));
        }
        let idx = (self.tree.nodes.len() / 2) as u32;
        let mut lo = [bounds.min[0], bounds.min[1], bounds.min[2], 0.0];
        let mut hi = [bounds.max[0], bounds.max[1], bounds.max[2], 0.0];
        if order.len() <= LEAF_SIZE {
            self.tree.stats.leaves += 1;
            let mut ids = [-1.0; LEAF_SIZE];
            let mut ranks = [0.0; LEAF_SIZE];
            for (lane, &id) in order.iter().enumerate() {
                ids[lane] = id as f32;
                if self.options.sah {
                    ranks[lane] = self.median_ranks[id as usize] as f32;
                } else if self.options.leaf_masks() && order.len() > 1 {
                    ranks[lane] = segment_certificate(bounds, self.aabbs[id as usize]);
                }
            }
            lo[3] = -1.0;
            hi[3] = order.len() as f32;
            self.tree.nodes.extend([lo, hi, ids, ranks]);
            return idx;
        }
        let (axis, mid) = if self.options.sah {
            crate::sah::partition(
                order,
                |&id| {
                    let b = self.aabbs[id as usize];
                    (glam::Vec3::from_array(b.min), glam::Vec3::from_array(b.max))
                },
                |&id| glam::Vec3::from_array(self.centroids[id as usize]),
                depth,
                LEAF_SIZE,
                true,
            )
        } else {
            median_partition(order, self.centroids, centers)
        };
        let (left, right) = order.split_at_mut(mid);
        self.tree.nodes.extend([lo, hi]);
        let left = self.node(left, depth + 1);
        let right = self.node(right, depth + 1);
        let link = if self.options.threaded {
            debug_assert_eq!(left, idx + 1);
            // Preorder guarantees an implicit left child. The escape index
            // skips this entire subtree and also serves as the end sentinel.
            self.tree.node_count() as f32
        } else {
            encode_left_link(left, axis, self.options.near_first)
        };
        self.tree.nodes[idx as usize * 2][3] = link;
        self.tree.nodes[idx as usize * 2 + 1][3] = right as f32;
        idx
    }
}

fn encode_left_link(left: u32, axis: usize, near_first: bool) -> f32 {
    // Keep the child ID in the integer part. Quarter hints are exact
    // below 2^22; larger IDs retain the legacy left-first order.
    left as f32
        + if near_first && left < 1 << 22 {
            (axis + 1) as f32 * 0.25
        } else {
            0.0
        }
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

    #[test]
    fn segment_leaf_preserves_layout_and_encloses_each_primitive() {
        let opts = ProxyBvhOptions {
            segment_masks: true,
            ..Default::default()
        };
        let mut rng = Lcg(0x99a87c);
        let mut boxes = Vec::new();
        for _ in 0..257 {
            let origin = [
                rng.unit() * 4000. - 2000.,
                rng.unit() * 15. - 7.,
                rng.unit() * 10. - 5.,
            ];
            let extent = [rng.unit() * 2., rng.unit() * 0.1, rng.unit()];
            boxes.push(Aabb {
                min: origin,
                max: std::array::from_fn(|i| origin[i] + extent[i]),
            });
        }
        let ordinary = build(&boxes);
        let masked = build_proxy(&boxes, opts);
        assert_eq!(ordinary.nodes.len(), masked.nodes.len());
        let mut at = 0;
        let mut tested = 0;
        while at < ordinary.nodes.len() {
            let a = masked.nodes[at];
            let b = masked.nodes[at + 1];
            assert_eq!(ordinary.nodes[at..at + 2], masked.nodes[at..at + 2]);
            if a[3] >= 0. {
                at += 2;
                continue;
            }
            let ids = masked.nodes[at + 2];
            assert_eq!(ids, ordinary.nodes[at + 2]);
            for lane in 0..b[3] as usize {
                if b[3] == 1. {
                    continue;
                }
                let src = boxes[ids[lane] as usize];
                let packed = masked.nodes[at + 3][lane];
                assert!(
                    (-16_777_216.0..=-1.0).contains(&packed),
                    "proof missing: {packed}"
                );
                let code = (-packed) as u32 - 1;
                for axis in 0..3 {
                    let lo = (code >> (8 * axis)) & 15;
                    let hi = (code >> (8 * axis + 4)) & 15;
                    let from = f64::from(a[axis]);
                    let extent = f64::from(b[axis]) - from;
                    // Independent cross-multiplied oracle checks inclusive endpoints.
                    assert!(from * 15. + extent * f64::from(lo) <= f64::from(src.min[axis]) * 15.);
                    assert!(from * 15. + extent * f64::from(hi) >= f64::from(src.max[axis]) * 15.);
                }
                tested += 1;
            }
            at += 4;
        }
        assert!(tested >= 250);
        let sah = ProxyBvhOptions {
            sah: true,
            ..Default::default()
        };
        assert_eq!(
            build_proxy(&boxes, sah).nodes,
            build_proxy(
                &boxes,
                ProxyBvhOptions {
                    segment_masks: true,
                    ..sah
                }
            )
            .nodes
        );
    }

    #[test]
    fn segment_certificate_rejects_bad_bounds_and_handles_flat_axes() {
        let leaf = Aabb {
            min: [-1.0, -0.0, 7.0],
            max: [1.0, 0.0, 7.0],
        };
        let encoded = segment_certificate(leaf, Aabb::point([0.0, 0.0, 7.0]));
        let bits = (-encoded) as u32 - 1;
        assert_eq!(bits, 0xf0f087);
        for bad in [
            Aabb::point([1.5, 0.0, 7.0]),
            Aabb::point([f32::NAN, 0.0, 7.0]),
            Aabb::point([0.0, f32::INFINITY, 7.0]),
            Aabb {
                min: [0.5, 0.0, 7.0],
                max: [-0.5, 0.0, 7.0],
            },
        ] {
            assert_eq!(segment_certificate(leaf, bad), 0.0);
        }
        let masked = ProxyBvhOptions {
            segment_masks: true,
            ..Default::default()
        };
        assert_eq!(build_proxy(&[leaf], masked).nodes, build(&[leaf]).nodes);
    }

    #[test]
    fn proxy_axis_hint_preserves_child_id_at_float_boundary() {
        for left in [
            1,
            (1 << 21) - 1,
            1 << 21,
            (1 << 22) - 1,
            1 << 22,
            (1 << 22) + 1,
        ] {
            for axis in 0..3 {
                let link = encode_left_link(left, axis, true);
                assert_eq!(link as u32, left);
                let recovered = (4.0 * link.fract()) as usize;
                assert_eq!(recovered, if left < 1 << 22 { axis + 1 } else { 0 });
                assert_eq!(encode_left_link(left, axis, false).fract(), 0.0);
            }
        }
    }

    #[test]
    fn sah_leaf_tie_ranks_reproduce_median_preorder() {
        let aabbs: Vec<_> = (0..83)
            .map(|i| {
                let x = if i < 80 { i as f32 * 0.013 } else { i as f32 };
                Aabb {
                    min: [x, 0.0, 0.0],
                    max: [x + 0.01, 1.0, 1.0],
                }
            })
            .collect();
        let median = build(&aabbs);
        let sah = build_proxy(
            &aabbs,
            ProxyBvhOptions {
                sah: true,
                ..Default::default()
            },
        );
        assert_ne!(median.stats.max_depth, sah.stats.max_depth);
        assert!(sah.stats.max_depth <= 30);
        let items = |tree: &FlatBvh| {
            let mut rows = Vec::new();
            let mut slot = 0;
            while slot < tree.nodes.len() {
                let lo = tree.nodes[slot];
                if lo[3] < 0.0 {
                    let count = tree.nodes[slot + 1][3] as usize;
                    for k in 0..count {
                        rows.push((
                            tree.nodes[slot + 2][k] as usize,
                            tree.nodes[slot + 3][k] as usize,
                        ));
                    }
                    slot += 4;
                } else {
                    slot += 2;
                }
            }
            rows
        };
        let median = items(&median);
        let mut sah = items(&sah);
        sah.sort_unstable_by_key(|row| row.1);
        assert_eq!(sah.len(), aabbs.len());
        assert_eq!(
            median.into_iter().map(|row| row.0).collect::<Vec<_>>(),
            sah.into_iter().map(|row| row.0).collect::<Vec<_>>()
        );
    }

    #[test]
    fn threaded_escape_keeps_pruned_dfs_order() {
        let aabbs: Vec<_> = (0..83)
            .map(|i| {
                let x = if i < 80 { i as f32 * 0.013 } else { i as f32 };
                Aabb {
                    min: [x, 0.0, 0.0],
                    max: [x + 0.01, 1.0, 1.0],
                }
            })
            .collect();
        for sah in [false, true] {
            let options = ProxyBvhOptions {
                sah,
                ..Default::default()
            };
            let baseline = build_proxy(&aabbs, options);
            let threaded = build_proxy(
                &aabbs,
                ProxyBvhOptions {
                    threaded: true,
                    ..options
                },
            );
            assert_eq!(threaded.node_count(), baseline.node_count());
            assert_eq!(threaded.nodes[0][3] as usize, threaded.node_count());
            for mask in 0..32usize {
                let hit = |n: usize| mask == 0 || (n.wrapping_mul(13) ^ mask) % 7 != 0;
                let mut expected = Vec::new();
                let mut work = vec![0];
                while let Some(n) = work.pop() {
                    let lo = baseline.nodes[2 * n];
                    let hi = baseline.nodes[2 * n + 1];
                    expected.push(n);
                    if hit(n) && lo[3] >= 0.0 {
                        assert_eq!(lo[3] as usize, n + 1);
                        work.push(hi[3] as usize);
                        work.push(lo[3] as usize);
                    }
                }
                let mut actual = Vec::new();
                let mut n = 0;
                while n < threaded.node_count() {
                    actual.push(n);
                    let lo = threaded.nodes[2 * n];
                    let next = if lo[3] < 0.0 {
                        n + 2
                    } else if hit(n) {
                        n + 1
                    } else {
                        lo[3] as usize
                    };
                    assert!(next > n && next <= threaded.node_count());
                    n = next;
                }
                assert_eq!(actual, expected, "SAH {sah}, test mask {mask}");
            }
        }
    }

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
