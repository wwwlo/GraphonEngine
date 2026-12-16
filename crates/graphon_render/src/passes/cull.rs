//! `gpu_cull` — фрустум-куллинг и компакция инстансов (фаза 5).
//!
//! Один compute-диспетч (ceil(N/64)) работает по инстансу: пишет видимые
//! инстансы в per-mesh списки и instanceCount indirect-аргументов. Счётчики
//! обнуляет CPU — заголовок и аргументы буфера перезаписываются каждый кадр
//! (см. stage.rs). Тени рисуют полный набор (identity = instance_index),
//! поэтому куллинг не влияет на casters вне фрустума.
//!
//! Окклюзионный отсев (Hi-Z против пирамиды глубины кадра N−1) живёт в
//! cs_cull; матем его решений продублирован ниже чистыми функциями —
//! юнит-тесты гоняют их без GPU (зеркало cull.wgsl, менять — синхронно).

use crate::stage::{FrameContext, CULL_WORKGROUP};
use glam::{Mat4, Vec3, Vec4, Vec4Swizzles};

/// Conservative classification of a bounding sphere against a view frustum.
/// Entirely inside clusters need no child/instance plane tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SphereFrustumClass {
    Outside,
    Intersecting,
    Inside,
}

/// Шесть нормализованных плоскостей Gribb–Hartmann, включая far. Нормали
/// вычисляются один раз на камеру, поэтому радиус остаётся в мировых единицах.
#[derive(Clone, Copy)]
pub struct Frustum {
    planes: [Vec4; 6],
}

impl Frustum {
    pub fn from_view_proj(vp: Mat4) -> Self {
        let mut planes = [
            vp.row(3) + vp.row(0),
            vp.row(3) - vp.row(0),
            vp.row(3) + vp.row(1),
            vp.row(3) - vp.row(1),
            vp.row(2),
            vp.row(3) - vp.row(2),
        ];
        for plane in &mut planes {
            let length = plane.truncate().length();
            if length > 0.0 {
                *plane /= length;
            }
        }
        Self { planes }
    }

    /// Unit-length frustum planes, shared by CPU cluster culling and the
    /// normalized planes uploaded to the GPU shadow-cull shader.
    pub fn planes(&self) -> [Vec4; 6] {
        self.planes
    }

    pub fn contains_sphere(&self, center: Vec3, radius: f32) -> bool {
        self.classify_sphere(center, radius) != SphereFrustumClass::Outside
    }

    /// The inside result means the entire sphere is within all six planes.
    /// Invalid bounds fail open, avoiding camera-dependent popping.
    pub fn classify_sphere(&self, center: Vec3, radius: f32) -> SphereFrustumClass {
        if !center.is_finite() || !radius.is_finite() || radius < 0.0 {
            return SphereFrustumClass::Intersecting;
        }
        let mut fully_inside = true;
        for plane in &self.planes {
            let distance = plane.truncate().dot(center) + plane.w;
            if !distance.is_finite() {
                return SphereFrustumClass::Intersecting;
            }
            if distance < -radius {
                return SphereFrustumClass::Outside;
            }
            if distance < radius {
                fully_inside = false;
            }
        }
        if fully_inside {
            SphereFrustumClass::Inside
        } else {
            SphereFrustumClass::Intersecting
        }
    }
}

/// Разовая проверка сферы; горячие циклы должны переиспользовать [`Frustum`].
pub fn sphere_in_frustum(center: Vec3, radius: f32, vp: Mat4) -> bool {
    Frustum::from_view_proj(vp).contains_sphere(center, radius)
}

/// Экранный покрытие сферы — результат `occlusion_rect`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcclRect {
    pub valid: bool,
    pub min_uv: [f32; 2],
    pub max_uv: [f32; 2],
    pub z_center: f32,
}

/// Conservative screen projection of the AABB enclosing the sphere.
fn projected_bounds(center: Vec3, radius: f32, vp: Mat4) -> Option<(OcclRect, f32)> {
    let mut min_uv = glam::Vec2::splat(f32::INFINITY);
    let mut max_uv = glam::Vec2::splat(f32::NEG_INFINITY);
    let mut z_front: f32 = 1.0;
    for i in 0..8 {
        let sign = Vec3::new(
            if i & 1 == 0 { -1.0 } else { 1.0 },
            if i & 2 == 0 { -1.0 } else { 1.0 },
            if i & 4 == 0 { -1.0 } else { 1.0 },
        );
        let c = vp * (center + sign * radius).extend(1.0);
        if !(c.w > 1e-6 && c.z > 0.0 && c.z <= c.w) {
            return None;
        }
        let ndc = c.xyz() / c.w;
        let uv = glam::Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
        min_uv = min_uv.min(uv);
        max_uv = max_uv.max(uv);
        z_front = z_front.min(ndc.z);
    }
    let c = vp * center.extend(1.0);
    Some((
        OcclRect {
            valid: min_uv.cmpge(glam::Vec2::ZERO).all() && max_uv.cmple(glam::Vec2::ONE).all(),
            min_uv: min_uv.to_array(),
            max_uv: max_uv.to_array(),
            z_center: c.z / c.w,
        },
        z_front,
    ))
}

pub fn occlusion_rect(center: Vec3, radius: f32, vp: Mat4) -> Option<OcclRect> {
    projected_bounds(center, radius, vp).map(|(rect, _)| rect)
}

/// Mip пирамиды под rect: тексел ≈ размеру rect в пикселях mip 0 (+сдвиг).
/// Зеркалит выбор mip в `occlusion_culled` (cull.wgsl).
pub fn pick_mip(size_px: f32, bias: f32, levels: u32) -> u32 {
    let m = size_px.max(1.0).log2().floor() + bias;
    m.clamp(0.0, levels.saturating_sub(1) as f32) as u32
}

/// Решение теста по одному тапу: тап окклюдирует, если его глубина ближе
/// тестовой с запасом (NDC z: меньше = ближе).
pub fn occluded(pyramid_max: f32, z_test: f32, margin: f32) -> bool {
    pyramid_max < z_test - margin
}

/// All covered MAX cells must be nearer than the conservative bound.
/// The GPU checks the entire covered mip rectangle.
pub fn occluded_all<const N: usize>(taps: [f32; N], z_front: f32, margin: f32) -> bool {
    let zt = z_front - margin;
    !taps.is_empty() && taps.iter().all(|&d| d < zt)
}

/// Conservative nearest projected depth of the enclosing AABB.
pub fn front_depth(center: Vec3, radius: f32, _cam_pos: Vec3, vp: Mat4) -> Option<f32> {
    projected_bounds(center, radius, vp).map(|(_, depth)| depth)
}

pub fn run(ctx: &mut FrameContext) {
    let instances = crate::procedural_scatter::total_instance_slots(ctx.snapshot) as u32;

    if instances == 0 {
        ctx.note_skip("нет инстансов");
        return;
    }

    // Hierarchy status is GPU-generated every camera frame. The final pass
    // restores each foliage object's original movement flag, then marks only
    // camera-rejected instances; the existing indirect compaction consumes it.
    ctx.resources.foliage_gpu.encode(ctx.encoder);

    let stamp = ctx.gpu_stamp_compute("cull early");
    let mut c = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cull early"),
            timestamp_writes: stamp,
        });
    c.set_pipeline(&ctx.resources.cull_pipeline);
    c.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    c.set_bind_group(1, ctx.resources.cull_group(), &[]);
    c.dispatch_workgroups(instances.div_ceil(CULL_WORKGROUP), 1, 1);
    drop(c);
    if ctx.resources.frame_two_phase {
        compact_graph(ctx, false);
    }
}

fn compact_graph(ctx: &mut FrameContext, final_pass: bool) {
    // These three camera lists occupy contiguous graph slots. Planar and
    // shadow lists are separate and must not extend camera compaction.
    let slots = ctx.resources.graph_draws.len()
        + ctx.resources.forward_graph_draws.len()
        + ctx.resources.glass_graph_draws.len()
        + ctx
            .resources
            .material_pass_draws
            .iter()
            .filter(|draw| draw.camera_slot.is_some())
            .count();
    if slots == 0 {
        return;
    }
    let stamp = ctx.gpu_stamp_compute(if final_pass {
        "graph final visibility"
    } else {
        "graph early visibility"
    });
    let mut pass = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("camera graph compaction"),
            timestamp_writes: stamp,
        });
    pass.set_pipeline(if final_pass {
        &ctx.resources.graph_final_pipeline
    } else {
        &ctx.resources.graph_early_pipeline
    });
    pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    pass.set_bind_group(1, ctx.resources.cull_group(), &[]);
    pass.dispatch_workgroups((slots as u32).div_ceil(CULL_WORKGROUP), 1, 1);
}
pub fn run_late(ctx: &mut FrameContext) {
    if !ctx.resources.frame_two_phase
        || crate::procedural_scatter::total_instance_slots(ctx.snapshot) == 0
    {
        ctx.note_skip("two-phase disabled / empty scene");
        return;
    }
    // Avoid simultaneous INDIRECT and writable STORAGE use of one buffer.
    ctx.encoder.copy_buffer_to_buffer(
        ctx.resources.cull_buffer(),
        ctx.resources.late_cull_dispatch_offset(),
        &ctx.resources.late_dispatch_buffer,
        0,
        12,
    );
    let stamp = ctx.gpu_stamp_compute("cull late");
    let mut pass = ctx
        .encoder
        .begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cull late"),
            timestamp_writes: stamp,
        });
    pass.set_pipeline(&ctx.resources.cull_late_pipeline);
    pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
    pass.set_bind_group(1, ctx.resources.cull_group(), &[]);
    pass.dispatch_workgroups_indirect(&ctx.resources.late_dispatch_buffer, 0);
    drop(pass);
    compact_graph(ctx, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Камера, смотрящая из (0,0,5) в начало координат (view −Z, z NDC 0..1).
    fn cam_vp(fov_deg: f32) -> Mat4 {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj =
            glam::camera::rh::proj::directx::perspective(fov_deg.to_radians(), 1.0, 0.1, 100.0);
        proj * view
    }

    #[test]
    fn sphere_frustum_includes_near_far_and_edge_contacts() {
        let vp = cam_vp(60.0);
        assert!(sphere_in_frustum(Vec3::ZERO, 0.5, vp));
        assert!(!sphere_in_frustum(Vec3::new(0.0, 0.0, 6.0), 0.5, vp));
        assert!(!sphere_in_frustum(Vec3::new(20.0, 0.0, 0.0), 0.5, vp));
        assert!(!sphere_in_frustum(Vec3::new(0.0, 0.0, -200.0), 0.5, vp));
        // Центр снаружи, но радиус пересекает боковую и дальнюю плоскости.
        assert!(sphere_in_frustum(Vec3::new(3.5, 0.0, 0.0), 0.75, vp));
        assert!(sphere_in_frustum(Vec3::new(0.0, 0.0, -95.5), 1.0, vp));
    }

    #[test]
    fn sphere_frustum_rejects_before_near_plane() {
        let vp = cam_vp(60.0);
        assert!(!sphere_in_frustum(Vec3::new(0.0, 0.0, 4.96), 0.01, vp));
        assert!(sphere_in_frustum(Vec3::new(0.0, 0.0, 4.91), 0.02, vp));
    }

    #[test]
    fn sphere_frustum_supports_orthographic_camera() {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::orthographic(-2.0, 2.0, -2.0, 2.0, 0.1, 100.0);
        let vp = proj * view;
        assert!(sphere_in_frustum(Vec3::ZERO, 0.5, vp));
        assert!(!sphere_in_frustum(Vec3::new(3.0, 0.0, 0.0), 0.5, vp));
        assert!(sphere_in_frustum(Vec3::new(2.25, 0.0, 0.0), 0.5, vp));
        assert!(!sphere_in_frustum(Vec3::new(0.0, 0.0, -200.0), 0.5, vp));
    }

    #[test]
    fn rect_center_sphere_is_symmetric_and_valid() {
        let vp = cam_vp(60.0);
        let r = occlusion_rect(Vec3::ZERO, 0.5, vp).expect("сфера перед камерой");
        assert!(r.valid);
        // Центр кадра: uv-центр rect ≈ (0.5, 0.5).
        let cu = (r.min_uv[0] + r.max_uv[0]) * 0.5;
        let cv = (r.min_uv[1] + r.max_uv[1]) * 0.5;
        assert!((cu - 0.5).abs() < 1e-5, "u-центр {cu}");
        assert!((cv - 0.5).abs() < 1e-5, "v-центр {cv}");
        assert!(r.min_uv[0] < r.max_uv[0] && r.min_uv[1] < r.max_uv[1]);
        // Глубина центра совпадает с прямой проекцией точки.
        let c = vp * Vec3::ZERO.extend(1.0);
        assert!((r.z_center - c.z / c.w).abs() < 1e-6);
        assert!((0.0..1.0).contains(&r.z_center));
    }

    #[test]
    fn shadow_plane_export_is_normalized_even_for_projection_scale() {
        let proj = cam_vp(65.0);
        let frustum = Frustum::from_view_proj(proj);
        for (index, plane) in frustum.planes().iter().enumerate() {
            let length = plane.truncate().length();
            assert!(
                (length - 1.0).abs() < 1e-4,
                "plane {index} must be normalized before uploading to GPU: {length}",
            );
        }
    }

    #[test]
    fn sphere_frustum_classification_is_conservative_for_clusters() {
        let vp = cam_vp(60.0);
        let frustum = Frustum::from_view_proj(vp);
        assert_eq!(
            frustum.classify_sphere(Vec3::ZERO, 0.05),
            SphereFrustumClass::Inside
        );
        assert_eq!(
            frustum.classify_sphere(Vec3::new(1_000.0, 0.0, 0.0), 0.1),
            SphereFrustumClass::Outside
        );
        assert_eq!(
            frustum.classify_sphere(Vec3::new(3.5, 0.0, 0.0), 0.75),
            SphereFrustumClass::Intersecting
        );
        assert_eq!(
            frustum.classify_sphere(Vec3::ZERO, f32::INFINITY),
            SphereFrustumClass::Intersecting
        );
        assert!(frustum.contains_sphere(Vec3::ZERO, f32::INFINITY));
    }

    #[test]
    fn rect_grows_with_radius_and_shifts_with_center() {
        let vp = cam_vp(60.0);
        let small = occlusion_rect(Vec3::ZERO, 0.25, vp).unwrap();
        let big = occlusion_rect(Vec3::ZERO, 0.5, vp).unwrap();
        let w_small = small.max_uv[0] - small.min_uv[0];
        let w_big = big.max_uv[0] - big.min_uv[0];
        assert!(w_big > w_small, "большая сфера шире на экране");
        // Сдвиг вправо (мир +X → NDC +x → uv u вверх при v-флипе y сохраняет).
        let right = occlusion_rect(Vec3::new(1.0, 0.0, 0.0), 0.5, vp).unwrap();
        let cu = (right.min_uv[0] + right.max_uv[0]) * 0.5;
        assert!(cu > 0.55, "сфера правее центра кадра: u = {cu}");
    }

    #[test]
    fn rect_none_behind_camera_and_on_near_plane() {
        let vp = cam_vp(60.0);
        // За камерой (z больше глаза): w < 0 → тест невозможен.
        assert!(occlusion_rect(Vec3::new(0.0, 0.0, 6.0), 0.5, vp).is_none());
        // На ближней плоскости (0.1): c.w ≈ 0.1 ≤ 2r → нестабильно, видим.
        assert!(occlusion_rect(Vec3::new(0.0, 0.0, 4.95), 0.1, vp).is_none());
    }

    #[test]
    fn mip_pick_follows_size_bias_and_clamps() {
        assert_eq!(pick_mip(1.0, 0.0, 10), 0);
        assert_eq!(pick_mip(255.9, 0.0, 10), 7);
        assert_eq!(pick_mip(256.0, 0.0, 10), 8);
        // Сдвиг вверх/вниз.
        assert_eq!(pick_mip(64.0, 2.0, 10), 8);
        assert_eq!(pick_mip(64.0, -2.0, 10), 4);
        // Кламп по числу уровней и отрицательный размер.
        assert_eq!(pick_mip(1e9, 0.0, 5), 4);
        assert_eq!(pick_mip(0.25, 0.0, 5), 0);
    }

    #[test]
    fn occluded_decision_respects_margin() {
        // Окклюдер (pyramid_min) ближе (меньше z) центра → отсев.
        assert!(occluded(0.3, 0.5, 0.002));
        // Окклюдер дальше центра → видим.
        assert!(!occluded(0.7, 0.5, 0.002));
        // Разница в пределах запаса → видим (защита от квантования глубины).
        assert!(!occluded(0.499, 0.5, 0.002));
        assert!(occluded(0.497, 0.5, 0.002));
    }

    /// Самоиммунитет: собственная передняя крышка сферы лежит в пирамиде
    /// ровно на z_front — тест против z_front с любым запасом обязан дать
    /// «видим». Регрессия: тест против глубины ЦЕНТРА ронял объекты,
    /// чья передняя крышка ближе центра больше чем на margin (близкие
    /// дистанции) — см. cull.wgsl. Третий столбец — якорь механизма бага:
    /// true = Δz(центр−крышка) превышает margin, центр-тест дал бы
    /// самоокклюзию.
    #[test]
    fn front_depth_self_immunity() {
        let vp = cam_vp(60.0);
        let cam = Vec3::new(0.0, 0.0, 5.0);
        for &(center, radius, center_test_would_self_cull) in &[
            (Vec3::new(0.8, 0.5, -3.0), 0.9f32, false),
            (Vec3::new(1.5, 0.0, 0.0), 1.2f32, true), // близко — Δz > margin
            (Vec3::new(-2.0, 1.0, -6.0), 2.5f32, true),
        ] {
            let zf = front_depth(center, radius, cam, vp).expect("перед камерой");
            // Собственная глубина в пирамиде ≈ z_front ± квантование мипа;
            // margin 0.002 перекрывает квантование — «не окклюдирован».
            assert!(
                !occluded(zf, zf, 0.002),
                "самоиммунитет: center={center:?} r={radius}"
            );
            let zc = {
                let c = vp * center.extend(1.0);
                c.z / c.w
            };
            assert_eq!(
                occluded(zf, zc, 0.002),
                center_test_would_self_cull,
                "центр-тест: center={center:?} r={radius}"
            );
        }
    }

    /// AND-агрегация: один дальний тап (небо/фон за окклюдером) спасает
    /// от отсева — частичное перекрытие rect = видим (консервативно).
    #[test]
    fn occluded_all_requires_full_coverage() {
        // Всё ближе z_front − margin → окклюзия.
        assert!(occluded_all([0.97, 0.97, 0.97, 0.97, 0.97], 0.99, 0.002));
        // Один тап — небо (1.0) → видим.
        assert!(!occluded_all([0.97, 0.97, 1.0, 0.97, 0.97], 0.99, 0.002));
        // Один тап в пределах запаса → видим.
        assert!(!occluded_all([0.97, 0.97, 0.989, 0.97, 0.97], 0.99, 0.002));
    }

    #[test]
    fn max_depth_test_requires_every_covered_cell() {
        let mut cells = [0.2; 36];
        assert!(occluded_all(cells, 0.8, 0.001));
        cells[13] = 1.0;
        assert!(!occluded_all(cells, 0.8, 0.001));
        assert!(!occluded_all([], 0.8, 0.001));
    }

    /// Ортографическая камера: w = 1 всегда — rect валиден вплоть до
    /// ближней плоскости (перспективный guard на w не срабатывает).
    #[test]
    fn ortho_rect_valid_near_eye() {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::orthographic(-2.0, 2.0, -2.0, 2.0, 0.1, 100.0);
        let vp = proj * view;
        let r = occlusion_rect(Vec3::new(1.0, 0.0, 0.0), 0.25, vp).expect("орто: w = 1");
        let cu = (r.min_uv[0] + r.max_uv[0]) * 0.5;
        assert!((cu - 0.75).abs() < 1e-4, "орто u-центр {cu}");
    }
}
