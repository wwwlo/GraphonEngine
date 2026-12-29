//! Draw-листы кадра и их сортировка (урок Flax: фиксированный набор списков,
//! у каждого — своя стратегия сортировки).
//!
//! `depth` здесь — дистанция до камеры; реальные ключи сортировки
//! (материал/PSO, транслуцентность, каскад тени) добавляются по мере
//! появления контента, контракт сортировок зафиксирован тестами.

/// Один дроукол, поставленный в список.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DrawCall {
    pub mesh: u32,
    pub material: u32,
    /// Дистанция до камеры.
    pub depth: f32,
    /// Пользовательская полезная нагрузка (индекс инстанса в снапшоте).
    pub id: u32,
}

/// Непрозрачный: front-to-back — ранний z-reject.
pub fn sort_opaque(calls: &mut [DrawCall]) {
    calls.sort_by(|a, b| a.depth.total_cmp(&b.depth).then(a.mesh.cmp(&b.mesh)));
}

/// Прозрачный: back-to-front — корректный блендинг.
pub fn sort_transparent(calls: &mut [DrawCall]) {
    calls.sort_by(|a, b| b.depth.total_cmp(&a.depth).then(b.mesh.cmp(&a.mesh)));
}

/// Sort transparent instances within each Shader Graph / section bucket by
/// view-space depth, far to near. A stable instance-index tie breaker makes
/// the result deterministic even when positions coincide.
pub(crate) fn sort_transparent_indices(indices: &mut [u32], depth: impl Fn(u32) -> f32) {
    indices.sort_unstable_by(|a, b| depth(*b).total_cmp(&depth(*a)).then_with(|| a.cmp(b)));
}

/// Прозрачные стекольные бакеты Shader Graph: back-to-front по дальнему
/// инстансу *данного чанка* (глубина вдоль взгляда, не расстояние²).
/// При равной глубине только секции того же mesh могут явно задать
/// порядок слоёв — например, жидкость под её стеклянной оболочкой.
pub(crate) fn sort_transparent_glass(
    calls: &mut [crate::resources::GraphDraw],
    priority: impl Fn(usize) -> i16,
) {
    calls.sort_by(|a, b| {
        b.depth
            .total_cmp(&a.depth)
            .then(a.mesh.cmp(&b.mesh))
            .then_with(|| priority(a.variant).cmp(&priority(b.variant)))
            .then(a.variant.cmp(&b.variant))
            .then(a.byte_offset.cmp(&b.byte_offset))
    });
}

/// Forward-геометрия (волосы, стекло без GBuffer): по материалу, затем ближе.
pub fn sort_forward(calls: &mut [DrawCall]) {
    calls.sort_by(|a, b| {
        a.material
            .cmp(&b.material)
            .then(a.depth.total_cmp(&b.depth))
    });
}

/// Декали: по материалу (стабильный порядок наложения), без дистанции.
pub fn sort_decals(calls: &mut [DrawCall]) {
    calls.sort_by(|a, b| a.material.cmp(&b.material).then(a.mesh.cmp(&b.mesh)));
}

/// Число каскадов CSM (Unigine: до 4).
pub const SHADOW_CASCADES: usize = 4;

/// Все draw-листы одного кадра.
#[derive(Default)]
pub struct FrameDrawLists {
    pub opaque: Vec<DrawCall>,
    pub decals: Vec<DrawCall>,
    pub forward: Vec<DrawCall>,
    pub transparent: Vec<DrawCall>,
    pub shadow_cascades: [Vec<DrawCall>; SHADOW_CASCADES],
}

impl FrameDrawLists {
    /// Сортирует все списки по их стратегии.
    pub fn sort(&mut self) {
        sort_opaque(&mut self.opaque);
        sort_decals(&mut self.decals);
        sort_forward(&mut self.forward);
        sort_transparent(&mut self.transparent);
        for cascade in &mut self.shadow_cascades {
            sort_opaque(cascade);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(spec: &[(u32, u32, f32)]) -> Vec<DrawCall> {
        spec.iter()
            .map(|&(mesh, material, depth)| DrawCall {
                mesh,
                material,
                depth,
                id: mesh,
            })
            .collect()
    }

    #[test]
    fn opaque_sorts_front_to_back() {
        let mut v = calls(&[(1, 0, 10.0), (2, 0, 1.0), (3, 0, 5.0)]);
        sort_opaque(&mut v);
        assert_eq!(v.iter().map(|c| c.mesh).collect::<Vec<_>>(), vec![2, 3, 1]);
    }

    #[test]
    fn transparent_bucket_indices_sort_by_view_depth() {
        let depths = [3.0f32, 12.0, 7.0, 12.0];
        let mut instances = [2u32, 0, 3, 1];
        sort_transparent_indices(&mut instances, |i| depths[i as usize]);
        assert_eq!(instances, [1, 3, 2, 0]);
        // A reordering of the input must not affect equal-depth ties.
        instances.reverse();
        sort_transparent_indices(&mut instances, |i| depths[i as usize]);
        assert_eq!(instances, [1, 3, 2, 0]);
    }

    #[test]
    fn transparent_sorts_back_to_front() {
        let mut v = calls(&[(1, 0, 1.0), (2, 0, 10.0), (3, 0, 5.0)]);
        sort_transparent(&mut v);
        assert_eq!(v.iter().map(|c| c.mesh).collect::<Vec<_>>(), vec![2, 3, 1]);
    }

    #[test]
    fn ties_are_deterministic_by_mesh() {
        let mut a = calls(&[(7, 0, 5.0), (3, 0, 5.0)]);
        let mut b = calls(&[(3, 0, 5.0), (7, 0, 5.0)]);
        sort_opaque(&mut a);
        sort_opaque(&mut b);
        assert_eq!(a, b);
    }

    #[test]
    fn global_transparent_graph_draws_sort_back_to_front_deterministically() {
        let draw = |mesh, variant, byte_offset, depth| crate::resources::GraphDraw {
            depth_faded: false,
            probe_base: false,
            variant,
            mesh,
            byte_offset,
            params_offset: 0,
            count: 1,
            first_index: 0,
            index_count: 3,
            lod: 0,
            depth,
            glass_depth: true,
        };
        let mut draws = vec![
            draw(4, 2, 64, 3.0),
            draw(7, 1, 32, 12.0),
            draw(3, 5, 96, 7.0),
            draw(3, 4, 80, 7.0),
        ];
        sort_transparent_glass(&mut draws, |_| 0);
        assert_eq!(
            draws
                .iter()
                .map(|draw| (draw.depth, draw.mesh, draw.variant))
                .collect::<Vec<_>>(),
            vec![(12.0, 7, 1), (7.0, 3, 4), (7.0, 3, 5), (3.0, 4, 2)]
        );
    }

    #[test]
    fn glass_layer_priority_only_resolves_same_mesh_and_depth() {
        let draw = |mesh, variant, byte_offset, depth| crate::resources::GraphDraw {
            depth_faded: false,
            probe_base: false,
            variant,
            mesh,
            byte_offset,
            params_offset: 0,
            count: 1,
            first_index: 0,
            index_count: 3,
            lod: 0,
            depth,
            glass_depth: true,
        };
        let authored_draws = [
            draw(3, 1, 16, 5.0), // shell
            draw(3, 7, 12, 5.0), // liquid (loaded later, should draw earlier)
            draw(3, 7, 48, 4.0), // same liquid priority may not cross depths
            draw(3, 1, 32, 6.0), // farther glass still precedes every nearer layer
            draw(4, 7, 64, 5.0), // same priority may not cross mesh-order ties
            draw(3, 7, 24, 5.0), // original intra-variant byte-offset tie-break
        ];
        let offsets = |draws: &[crate::resources::GraphDraw]| {
            draws
                .iter()
                .map(|draw| draw.byte_offset)
                .collect::<Vec<_>>()
        };
        let mut draws = authored_draws;
        sort_transparent_glass(&mut draws, |_| 0);
        assert_eq!(offsets(&draws), [32, 16, 12, 24, 64, 48]);
        draws.reverse();
        sort_transparent_glass(&mut draws, |variant| if variant == 7 { -1 } else { 0 });
        assert_eq!(offsets(&draws), [32, 12, 24, 16, 64, 48]);
    }

    #[test]
    fn nan_depth_lands_last_in_opaque() {
        // total_cmp размещает NaN детерминированно (последним), без паники.
        let mut v = calls(&[(1, 0, f32::NAN), (2, 0, 3.0)]);
        sort_opaque(&mut v);
        assert_eq!(v[0].mesh, 2);
    }
}
